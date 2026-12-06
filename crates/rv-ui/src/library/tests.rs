//! Headless coverage for the virtualized track table and its menus.

use rv_plugin_properties::PropertiesTabState;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::test::{ClickOptions, ElementSnapshot, TestEventExt, TestQueryExt, TestWindowExt};
use gpui_kit::{
    AppContext, Entity, ExternalPaths, FileDropEvent, InputEvent as _, Keystroke, Modifiers,
    MouseButton, ScrollDelta, SharedString, TestAppContext, WindowOptions, point, px, size,
};
use rv_app::HeadlessDesktopShellHooks;
use rv_audio::PlayerStatus;
use rv_core::{ColumnId, DockZoneId, LibraryQuery, LibraryView, SortDir, SortField, SortSpec};
use rv_db::NewTrack;
use rv_i18n::Locale;
use rv_ui_kit::format::{format_bytes, format_codec_label, format_duration};

use super::TrackTableView;
use super::formatting::{
    cell_text, clamp_column_width, drag_track_ids, format_compact_audio_spec, insertion_reorder,
    move_selection, plain_sort_replacing_secondary, resolved_widths, shift_sort, summarize_health,
    visual_align_name,
};
use crate::layout::ProjectTabsBar;
use crate::state::{TrackClipboardMode, WorkbenchState};
use crate::test_support::{boot_state, until, window_options};
use rv_ui_kit::components::ToastTone;
use rv_ui_kit::theme;

const PLAYBACK_FIXTURE_MS: u32 = 5_000;

#[gpui_kit::test]
fn row_context_menu_groups_file_actions_and_names_tsv_copy(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 900., 820.);
    let ids = seed(&state, cx, 1);
    cx.update_window(window, |_, window, cx| {
        for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
            window.render_frame(cx);
            window.right_click(format!("track-row-{}", ids[0]), cx);
            let reveal = window.find("ctx-reveal").bounds();
            let copy_path = window.find("ctx-copy-paths").bounds();
            assert!(
                (copy_path.top() - reveal.bottom()).as_f32().abs() < 5.,
                "file actions must be adjacent"
            );
            assert!(window.find("ctx-copy-tsv").label().unwrap().contains("TSV"));
            window.press("escape", cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn row_menu_has_no_organize_or_dedupe_entries(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 900., 820.);
    let ids = seed(&state, cx, 1);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{}", ids[0]), cx);
        let menu = window.find("track-context-menu");
        assert!(
            window.try_find("ctx-organize").is_none(),
            "ctx-organize must be absent"
        );
        assert!(window.try_find("ctx-dedupe").is_none());
        assert!(window.try_find("ctx-transcode-add").is_some());

        let last = window
            .within("track-context-menu")
            .elements()
            .into_iter()
            .rfind(|element| element.visible() && element.role().is_some())
            .expect("last visible menu entry");
        assert_eq!(last.role(), Some(gpui_kit::Role::MenuItem));
        // Separators are unobserved, so only the menu padding and border may follow the last row.
        assert_eq!(
            menu.bounds().bottom() - last.bounds().bottom(),
            rv_ui_kit::theme::metrics::SPACE_4 + px(1.)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn playing_row_indicator_distinguishes_active_playing_from_hover(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 900., 420.);
    let ids = seed(&state, cx, 2);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let row = state.tracks_page().rows[0].clone();
            state.set_playback_preview(
                rv_audio::PlayerStateSnapshot {
                    track_id: Some(ids[0]),
                    status: PlayerStatus::Playing,
                    ..Default::default()
                },
                Some(row),
                cx,
            );
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.hover(format!("track-row-{}", ids[1]), cx);
        let mut filled_indicator = |id| {
            window
                .within(format!("track-index-{id}"))
                .try_find("track-active-play-indicator")
                .is_some_and(|el| el.visible())
        };
        assert!(
            filled_indicator(ids[0]),
            "the playing row must paint a filled play indicator"
        );
        assert!(
            !filled_indicator(ids[1]),
            "hover must not look like active playback"
        );
        assert!(window.find(format!("track-play-{}", ids[1])).visible());
    })
    .unwrap();
}

fn boot(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<TrackTableView>,
    Entity<WorkbenchState>,
    Arc<HeadlessDesktopShellHooks>,
) {
    let hooks = Arc::new(HeadlessDesktopShellHooks::default());
    let state = boot_state(cx, true, |config| config.shell_hooks = Some(hooks.clone()));
    cx.update(|cx| {
        let (window, view) = gpui_kit::open_window(
            window_options(size(px(width), px(height))),
            cx,
            |window, cx| {
                let table = cx.new(|cx| TrackTableView::new(state.clone(), window, cx));
                cx.new(|_| WorkbenchTable(table))
            },
        )
        .expect("window");
        (window, view.read(cx).0.clone(), state, hooks)
    })
}

struct WorkbenchTable(Entity<TrackTableView>);

impl gpui_kit::Render for WorkbenchTable {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        gpui_kit::div()
            .size_full()
            .key_context("Workbench")
            .child(self.0.clone())
    }
}

fn render(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .expect("render");
}

fn label(window: &mut impl TestWindowExt, id: &str) -> String {
    window
        .try_find(SharedString::from(id.to_owned()))
        .unwrap_or_else(|| panic!("missing {id}"))
        .label()
        .unwrap_or("")
        .to_owned()
}

fn track(index: i64, title: &str) -> NewTrack {
    NewTrack {
        path: format!("/tmp/rv-table/{title}.flac"),
        track_key: format!("track-{index}-{title}"),
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: 1536,
        mtime: 1,
        container: "flac".into(),
        codec: "flac".into(),
        duration_ms: 125_000,
        bitrate: Some(900),
        sample_rate: Some(96_000),
        channels: Some(2),
        bit_depth: Some(24),
        title: Some(title.into()),
        artist: Some(format!("Artist {index}")),
        album: Some("Album".into()),
        album_artist: Some("Album Artist".into()),
        genre: Some("Jazz".into()),
        year: Some(1998),
        track_no: Some(index),
        track_total: Some(12),
        disc_no: Some(2),
        disc_total: Some(2),
        comment: None,
        has_cover: true,
        cover_hash: Some("hash".into()),
        tags: Default::default(),
        writable: true,
        scan_error: None,
    }
}

fn seed(state: &Entity<WorkbenchState>, cx: &mut TestAppContext, count: i64) -> Vec<i64> {
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let tracks = (1..=count)
                .map(|index| track(index, &format!("Title {index:03}")))
                .collect::<Vec<_>>();
            let report = state.app().repo().upsert_tracks(&tracks).expect("upsert");
            let ids = tracks
                .iter()
                .filter_map(|item| report.track_ids_by_key.get(&item.track_key).copied())
                .collect::<Vec<_>>();
            let worklist = state.active_worklist_id().expect("worklist");
            state.add_tracks_to_worklist_now(worklist, ids.clone(), cx);
            let mut query = state.query().clone();
            query.limit = Some(500);
            query.sort = Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            });
            state.set_query(query, cx);
            ids
        })
    })
}

#[test]
fn formatters_match_the_electron_table() {
    assert_eq!(format_duration(0), "0:00");
    assert_eq!(format_duration(125_000), "2:05");
    assert_eq!(format_duration(3_661_000), "1:01:01");
    assert_eq!(format_bytes(0), "0 B");
    assert_eq!(format_bytes(1536), "1.5 KB");
    assert_eq!(format_bytes(1280), "1.3 KB");
    assert_eq!(format_codec_label("", "", true), "CUE·—");
    assert_eq!(format_codec_label("m4a", "aac", false), "AAC");
    assert_eq!(format_codec_label("flac", "flac", true), "CUE·FLAC");
    let mut row = track(1, "Spec");
    let id = 7;
    row.path = format!("/tmp/{id}");
    let spec = format_compact_audio_spec(&rv_core::TrackRow {
        id,
        title: row.title.clone(),
        artist: row.artist.clone(),
        album: row.album.clone(),
        album_artist: row.album_artist.clone(),
        codec: row.codec.clone(),
        container: row.container.clone(),
        duration_ms: row.duration_ms,
        bitrate: row.bitrate,
        sample_rate: row.sample_rate,
        bit_depth: row.bit_depth,
        channels: row.channels,
        genre: row.genre.clone(),
        has_cover: row.has_cover,
        cover_hash: row.cover_hash.clone(),
        missing: false,
        scan_error: false,
        year: row.year,
        track_no: row.track_no,
        track_total: row.track_total,
        disc_no: row.disc_no,
        disc_total: row.disc_total,
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size_bytes: row.size,
        mtime: row.mtime,
        added_at: "2020-01-02T00:00:00Z".into(),
        writable: true,
        path: row.path.clone(),
    })
    .expect("spec");
    assert_eq!(spec, "FLAC 24/96 · 900k");
    assert_eq!(visual_align_name(rv_core::ColumnAlign::Left, true), "right");
    assert_eq!(visual_align_name(rv_core::ColumnAlign::Right, true), "left");
    assert_eq!(
        visual_align_name(rv_core::ColumnAlign::Center, true),
        "center"
    );

    let mut query = LibraryQuery::default();
    for field in [
        SortField::Title,
        SortField::Artist,
        SortField::Album,
        SortField::Year,
        SortField::Path,
    ] {
        query = shift_sort(&query, field);
    }
    assert!(query.then_by.as_ref().is_some_and(|specs| specs.len() <= 3));
    assert_eq!(query.then_by.as_ref().map(Vec::len), Some(3));

    let order = vec![1, 2, 3, 4];
    assert_eq!(move_selection(&order, &[2, 3], -1), vec![2, 3, 1, 4]);
    assert_eq!(insertion_reorder(&order, &[1, 4], 3), vec![2, 3, 1, 4]);
    let multi: std::sync::Arc<[i64]> = std::sync::Arc::from([1, 4]);
    let first = drag_track_ids(&multi, true, 1);
    let second = drag_track_ids(&multi, true, 4);
    assert!(std::sync::Arc::ptr_eq(&first, &second));
    assert_eq!(&*first, &[1, 4]);
    let single: std::sync::Arc<[i64]> = std::sync::Arc::from([1]);
    assert_eq!(&*drag_track_ids(&single, true, 1), &[1]);
    assert_eq!(&*drag_track_ids(&multi, false, 2), &[2]);
    assert_eq!(clamp_column_width(ColumnId::Cover, 0.), 36.0);
    assert_eq!(clamp_column_width(ColumnId::Title, 4000.), 2000.0);

    let mut manual = std::collections::BTreeMap::new();
    manual.insert("cover".to_owned(), 36);
    let widths = resolved_widths(
        &[ColumnId::Cover],
        false,
        800.0,
        &std::collections::HashMap::new(),
        &manual,
    );
    assert_eq!(widths[0].1, 36.0);

    let mut query = LibraryQuery {
        sort: Some(SortSpec {
            field: SortField::Title,
            dir: SortDir::Asc,
        }),
        then_by: Some(vec![SortSpec {
            field: SortField::Artist,
            dir: SortDir::Asc,
        }]),
        ..LibraryQuery::default()
    };
    query = plain_sort_replacing_secondary(&query, SortField::Title);
    assert!(query.then_by.is_none());
    assert_eq!(query.sort.expect("desc").dir, SortDir::Desc);
    query = plain_sort_replacing_secondary(&query, SortField::Title);
    assert_eq!(
        query.sort.expect("cleared").field,
        SortField::WorklistPosition
    );
    query = plain_sort_replacing_secondary(&query, SortField::Album);
    assert_eq!(
        query.sort.expect("album"),
        SortSpec {
            field: SortField::Album,
            dir: SortDir::Asc,
        }
    );
}

#[gpui_kit::test]
fn virtualized_rows_do_not_materialize_the_whole_page(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 720.0, 180.0);
    cx.update(|cx| view.update(cx, |view, cx| view.set_auto_size(false, cx)));
    let ids = seed(&state, cx, 150);
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        let visible = ids
            .iter()
            .filter(|id| window.try_find(format!("track-row-{id}")).is_some())
            .count();
        assert!(visible > 0, "first rows should paint");
        assert!(
            visible < ids.len(),
            "uniform_list materialized {visible} of {} rows",
            ids.len()
        );
    })
    .expect("virtualized");
    cx.update_window(window, |_, window, cx| {
        let header: ElementSnapshot = window.find("track-table-header");
        let row: ElementSnapshot = window.find(format!("track-row-{}", ids[0]));
        assert_eq!(header.bounds().size.height, px(25.));
        assert_eq!(row.bounds().size.height, px(27.));
        assert!(
            !window
                .find_all_by_role(gpui_kit::Role::ColumnHeader)
                .is_empty()
        );
        let title_x = window.find("col-header-title").bounds().origin.x;
        window.scroll("track-table-rows", ScrollDelta::Lines(point(-3., 0.)), cx);
        let scrolled_x = window.find("col-header-title").bounds().origin.x;
        assert!(scrolled_x < title_x);
        assert_eq!(
            scrolled_x,
            window
                .find(format!("cell-title-{}", ids[0]))
                .bounds()
                .origin
                .x
        );
        window.scroll("track-table-rows", ScrollDelta::Lines(point(0., -12.)), cx);
        assert_eq!(
            window.find("track-table-header").bounds().origin.y,
            header.bounds().origin.y
        );
        assert_eq!(
            window.find("col-header-title").bounds().origin.x,
            scrolled_x
        );
        assert!(window.try_find(format!("track-row-{}", ids[0])).is_none());
    })
    .expect("sticky header and native scrolling");
    cx.update(|cx| {
        view.update(cx, |view, _cx| {
            view.scroll_handle
                .scroll_to_item(80, gpui_kit::ScrollStrategy::Center);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        let later = ids[80];
        assert!(
            window.try_find(format!("track-row-{later}")).is_some(),
            "scrolling should reveal a later row"
        );
    })
    .expect("later row");
}

#[gpui_kit::test]
fn columns_sort_resize_reorder_and_picker(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 1100.0, 640.0);
    cx.update(|cx| {
        assert!(state.read(cx).auto_size_columns());
        view.update(cx, |view, cx| view.set_auto_size(false, cx));
    });
    let ids = seed(&state, cx, 2);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut rows = Vec::new();
            let mut cue = track(9, "Cue Song");
            cue.cue_path = Some("/tmp/disc.cue".into());
            cue.writable = false;
            cue.has_cover = false;
            rows.push(cue);
            let mut missing = track(10, "Gone");
            missing.path = "/tmp/missing-track.flac".into();
            missing.track_key = "missing-key".into();
            rows.push(missing);
            let report = state.app().repo().upsert_tracks(&rows).expect("upsert");
            let extra = rows
                .iter()
                .filter_map(|item| report.track_ids_by_key.get(&item.track_key).copied())
                .collect::<Vec<_>>();
            let worklist = state.active_worklist_id().expect("worklist");
            state.add_tracks_to_worklist_now(worklist, extra.clone(), cx);
            state
                .app()
                .repo()
                .mark_missing_paths(&["/tmp/missing-track.flac".into()])
                .expect("missing");
            state.set_visible_columns(ColumnId::ALL.to_vec(), cx);
            state.reload_tracks(cx);
        });
    });
    render(cx, window);
    let first = ids[0];
    cx.update_window(window, |_, window, cx| {
        for column in ColumnId::ALL {
            assert!(
                window
                    .try_find(format!("col-header-{}", column.as_str()))
                    .is_some()
            );
        }
        let title = label(window, &format!("cell-title-{first}"));
        assert_eq!(title, "Title 001");
        assert_eq!(label(window, &format!("cell-artist-{first}")), "Artist 1");
        assert_eq!(label(window, &format!("cell-album-{first}")), "Album");
        assert_eq!(label(window, &format!("cell-format-{first}")), "FLAC");
        assert_eq!(label(window, &format!("cell-duration-{first}")), "2:05");
        assert_eq!(label(window, &format!("cell-genre-{first}")), "Jazz");
        assert_eq!(label(window, &format!("cell-year-{first}")), "1998");
        assert_eq!(label(window, &format!("cell-trackNo-{first}")), "1");
        assert_eq!(label(window, &format!("cell-discNo-{first}")), "2");
        assert_eq!(
            label(window, &format!("cell-albumArtist-{first}")),
            "Album Artist"
        );
        assert_eq!(
            label(window, &format!("cell-sampleSpec-{first}")),
            "FLAC 24/96 · 900k"
        );
        assert_eq!(label(window, &format!("cell-bitrate-{first}")), "900k");
        assert_eq!(label(window, &format!("cell-size-{first}")), "1.5 KB");
        assert!(label(window, &format!("cell-path-{first}")).contains("Title 001"));
        assert_eq!(label(window, &format!("cell-added-at-{first}")).len(), 10);
        assert!(window.try_find(format!("cover-open-{first}")).is_some());
        let page = state.read(cx).tracks_page().clone();
        let cue = page
            .rows
            .iter()
            .find(|row| row.cue_path.is_some())
            .expect("cue");
        assert!(window.try_find(format!("cue-badge-{}", cue.id)).is_some());
        assert!(
            window
                .try_find(format!("readonly-badge-{}", cue.id))
                .is_some()
        );
        let missing = page.rows.iter().find(|row| row.missing).expect("missing");
        let missing_id = SharedString::from(format!("track-row-{}", missing.id));
        assert_eq!(
            window
                .try_find(missing_id)
                .and_then(|item| item.description().map(str::to_owned))
                .unwrap_or_default(),
            rv_i18n::t(Locale::EnUs, "library.table.health.missingFile")
        );
        assert_eq!(
            label(window, &format!("health-{}", missing.id)),
            rv_i18n::t(Locale::EnUs, "library.table.health.missingFile")
        );
        let shown = cell_text(&page.rows[0], ColumnId::Health, Locale::EnUs);
        assert_eq!(summarize_health(&page.rows[0], Locale::EnUs).label, shown);
    })
    .expect("cells");

    let saved_cols = cx.update(|cx| {
        let cols = state.read(cx).visible_columns().to_vec();
        state.update(cx, |state, cx| {
            state.set_visible_columns(
                vec![
                    ColumnId::Cover,
                    ColumnId::Title,
                    ColumnId::Artist,
                    ColumnId::Album,
                    ColumnId::Format,
                    ColumnId::Health,
                    ColumnId::Duration,
                    ColumnId::Year,
                ],
                cx,
            );
            state.set_locale(Locale::Ar, cx);
        });
        cols
    });
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        let title_id = SharedString::from(format!("cell-title-{first}"));
        let year_id = SharedString::from(format!("cell-year-{first}"));
        let title_snap = window.find(title_id);
        let year_snap = window.find(year_id);
        assert!(matches!(title_snap.description(), None | Some("")));
        assert!(matches!(year_snap.description(), None | Some("")));
        let title_bounds = title_snap.bounds();
        let year_bounds = year_snap.bounds();
        let painted = gpui_kit::base::test_support::texts(window);
        let title_path = title_snap.path().to_vec();
        let year_path = year_snap.path().to_vec();
        let title_text = painted
            .iter()
            .find(|text| text.visible() && text.path().starts_with(&title_path))
            .expect("painted title text")
            .bounds();
        let year_text = painted
            .iter()
            .find(|text| text.visible() && text.path().starts_with(&year_path))
            .expect("painted year text")
            .bounds();
        assert!(
            title_text.center().x > title_bounds.center().x,
            "RTL title text {title_text:?} should align right in {title_bounds:?}"
        );
        assert!(
            year_text.center().x < year_bounds.center().x,
            "RTL year text {year_text:?} should mirror left in {year_bounds:?}"
        );
    })
    .expect("rtl");
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_visible_columns(saved_cols, cx);
            state.set_locale(Locale::EnUs, cx);
        });
    });
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        window.click("col-header-title", cx);
    })
    .expect("sort asc");
    cx.update(|cx| {
        let sort = state.read(cx).query().sort.expect("sort");
        assert_eq!(sort.field, SortField::Title);
        assert_eq!(sort.dir, SortDir::Asc);
    });
    cx.update_window(window, |_, window, cx| {
        window.click("col-header-title", cx);
    })
    .expect("sort desc");
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).query().sort.expect("sort").dir,
            SortDir::Desc
        );
    });
    cx.update_window(window, |_, window, cx| {
        for id in [
            "col-header-artist",
            "col-header-album",
            "col-header-format",
            "col-header-duration",
        ] {
            window.click_with_modifiers(id, Modifiers::shift(), cx);
        }
    })
    .expect("shift sort");
    cx.update(|cx| {
        let then_by = state.read(cx).query().then_by.clone().unwrap_or_default();
        assert_eq!(then_by.len(), 3);
    });
    cx.update_window(window, |_, window, _| {
        let text = |column: &str| {
            let path = window.find(format!("col-sort-{column}")).path().to_vec();
            gpui_kit::base::test_support::texts(window)
                .into_iter()
                .find(|text| text.path().starts_with(&path))
                .map(|text| text.text().to_owned())
        };
        assert_eq!(text("title").as_deref(), Some("1"));
        assert_eq!(text("album").as_deref(), Some("2"));
        assert_eq!(text("duration").as_deref(), Some("4"));
    })
    .expect("sort rank badges");

    let rendered_before = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("col-header-title").bounds().size.width.as_f32()
        })
        .expect("title bounds");
    let before = cx.update(|cx| {
        state
            .read(cx)
            .column_widths()
            .get("title")
            .copied()
            .unwrap_or(240)
    });
    cx.update_window(window, |_, window, cx| {
        window.drag_to("col-resize-title", "col-header-album", cx);
    })
    .expect("resize");
    let after = cx.update(|cx| state.read(cx).column_widths().get("title").copied());
    assert!(
        matches!(after, Some(after) if after != before && (after as f32) > rendered_before),
        "resize writes a wider title, before {before} rendered {rendered_before} after {after:?}"
    );

    cx.update_window(window, |_, window, cx| {
        window.click_with_options("col-resize-artist", ClickOptions::new().with_count(2), cx);
    })
    .expect("auto fit");
    cx.update(|cx| {
        assert!(!state.read(cx).auto_size_columns());
        assert!(state.read(cx).column_widths().contains_key("artist"));
    });

    let before_order = cx.update(|cx| view.read(cx).column_order.clone());
    cx.update_window(window, |_, window, cx| {
        window.drag_to("col-header-title", "col-header-album", cx);
    })
    .expect("reorder");
    let mut expected = before_order;
    let from = expected
        .iter()
        .position(|column| *column == ColumnId::Title)
        .unwrap();
    let to = expected
        .iter()
        .position(|column| *column == ColumnId::Album)
        .unwrap();
    expected.remove(from);
    expected.insert(to, ColumnId::Title);
    assert_eq!(cx.update(|cx| view.read(cx).column_order.clone()), expected);

    cx.update_window(window, |_, window, cx| {
        window.right_click("col-header-title", cx);
    })
    .expect("picker");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("column-header-context-menu").is_some());
        window.click("col-menu-auto-size", cx);
    })
    .expect("auto size");
    cx.update(|cx| assert!(state.read(cx).auto_size_columns()));
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.find("col-menu-auto-size").checked(), Some(true));
        window.click("col-menu-toggle-title", cx);
        assert_eq!(window.find("col-menu-toggle-title").checked(), Some(false));
        assert!(window.try_find("col-header-title").is_none());
        window.click("col-menu-toggle-title", cx);
        window.scroll(
            "column-header-context-menu",
            ScrollDelta::Pixels(point(px(0.), px(-600.))),
            cx,
        );
        window.click("col-menu-reset", cx);
    })
    .expect("reset");
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).visible_columns(),
            rv_core::CORE_COLUMN_IDS.as_slice()
        );
        assert!(state.read(cx).auto_size_columns());
        assert_eq!(
            view.read(cx).column_order,
            rv_core::CORE_COLUMN_IDS.to_vec()
        );
    });
}

#[gpui_kit::test]
fn selection_keyboard_and_worklist_removal(cx: &mut TestAppContext) {
    let (window, _view, state, _) = boot(cx, 900.0, 520.0);
    let ids = seed(&state, cx, 4);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[0]), cx);
        window.click_with_modifiers(format!("track-row-{}", ids[1]), Modifiers::control(), cx);
        window.click_with_modifiers(format!("track-row-{}", ids[3]), Modifiers::shift(), cx);
    })
    .expect("select");
    let selected = cx.update(|cx| state.read(cx).selected_track_ids().to_vec());
    assert_eq!(selected, ids[1..]);

    cx.update_window(window, |_, window, cx| {
        window.click("track-table-view", cx);
        window.press("cmd-a", cx);
    })
    .expect("select all");
    cx.update(|cx| {
        assert_eq!(state.read(cx).selected_track_ids().len(), ids.len());
    });
    cx.update_window(window, |_, window, cx| {
        window.press("down", cx);
        window.press("home", cx);
        window.press("end", cx);
        window.press("enter", cx);
    })
    .expect("navigate");
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).player_snapshot().track_id,
            Some(*ids.last().unwrap())
        );
    });
    cx.update_window(window, |_, window, cx| {
        window.press("backspace", cx);
    })
    .expect("remove from default");
    cx.run_until_parked();
    let removed = *ids.last().expect("last");
    cx.update(|cx| {
        assert!(
            state
                .read(cx)
                .tracks_page()
                .rows
                .iter()
                .all(|row| row.id != removed)
        );
        assert_eq!(state.read(cx).tracks_page().rows.len(), ids.len() - 1);
    });

    let playlist = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state
                .create_worklist_now(Some("Night".into()), None, cx)
                .expect("playlist")
                .id
        })
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.add_tracks_to_worklist_now(playlist, ids.clone(), cx);
            state.select_worklist(playlist, cx);
            state.select_tracks(vec![ids[0]], cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[0]), cx);
        window.press("delete", cx);
    })
    .expect("remove");
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            state
                .read(cx)
                .tracks_page()
                .rows
                .iter()
                .all(|row| row.id != ids[0])
        );
    });
}

#[gpui_kit::test]
fn cmd_shift_z_prefers_tag_edit_undo_over_playlist_redo(cx: &mut TestAppContext) {
    let (window, _view, state, _) = boot(cx, 900.0, 480.0);
    let ids = seed(&state, cx, 3);
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("metadata.wav");
    write_pcm_wav(&wav);
    let metadata_undo = std::rc::Rc::new(std::cell::Cell::new(0));
    let (app, runtime) = cx.update(|cx| {
        crate::actions::install_workbench(&state, cx);
        crate::actions::register_app_actions(cx);
        crate::actions::bind_global_keys(cx);
        let calls = metadata_undo.clone();
        cx.on_action(move |_: &crate::actions::EditUndo, cx| {
            calls.set(calls.get() + 1);
            cx.propagate();
        });
        let snapshot = state.read(cx);
        snapshot
            .app()
            .db()
            .with_conn(|conn| {
                conn.execute(
                "UPDATE tracks SET path = ?1, container = 'wav', codec = 'pcm_s16le' WHERE id = ?2",
                (wav.to_str().unwrap(), ids[0]),
            )?;
                Ok(())
            })
            .unwrap();
        (snapshot.app().clone(), snapshot.tokio_handle().clone())
    });
    let edit = runtime
        .block_on(app.update_tags(rv_core::UpdateTagsInput {
            source: None,
            summary: "Metadata edit".into(),
            edits: vec![rv_core::TrackEditPlan {
                track_id: ids[0],
                fields: std::collections::BTreeMap::from([(
                    "TITLE".into(),
                    rv_core::FieldAction::Set {
                        values: vec!["Metadata edit".into()],
                    },
                )]),
                cover: None,
            }],
        }))
        .unwrap();
    assert_eq!(edit.updated_track_ids, [ids[0]]);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_last_edit_batch_id(Some(edit.batch_id), cx);
            state.reload_library(cx);
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[1]), cx);
        assert_eq!(
            window.find(format!("track-row-{}", ids[1])).focused(),
            Some(true)
        );
        window.press("alt-up", cx);
    })
    .expect("reorder");
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| window.press("cmd-z", cx))
        .unwrap();
    assert_eq!(row_ids(cx, &state), ids);
    cx.update_window(window, |_, window, cx| window.press("cmd-shift-z", cx))
        .unwrap();
    assert_eq!(
        row_ids(cx, &state),
        ids,
        "tag undo must leave playlist redo pending"
    );
    assert_eq!(metadata_undo.get(), 1, "tag undo action must be dispatched");
    until(cx, |cx| {
        cx.update(|cx| state.read(cx).last_edit_batch_id().is_none())
    });
    let restored = app.repo().get_tracks(&ids[..1]).unwrap().remove(0);
    assert_ne!(restored.row.title.as_deref(), Some("Metadata edit"));
    cx.update_window(window, |_, window, cx| window.press("ctrl-shift-z", cx))
        .unwrap();
    assert_eq!(
        row_ids(cx, &state),
        [ids[1], ids[0], ids[2]],
        "without a tag edit, Shift+Z still redoes playlist order"
    );
}

#[gpui_kit::test]
fn playlist_redo_keystroke_and_native_metadata_undo_dispatch_separately(cx: &mut TestAppContext) {
    let (window, _view, state, _) = boot(cx, 900.0, 480.0);
    let ids = seed(&state, cx, 3);
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("metadata.wav");
    write_pcm_wav(&wav);
    let metadata_undo = std::rc::Rc::new(std::cell::Cell::new(0));
    let (app, runtime) = cx.update(|cx| {
        crate::actions::install_workbench(&state, cx);
        crate::actions::register_app_actions(cx);
        crate::actions::bind_global_keys(cx);
        let calls = metadata_undo.clone();
        cx.on_action(move |_: &crate::actions::EditUndo, cx| {
            calls.set(calls.get() + 1);
            cx.propagate();
        });
        let snapshot = state.read(cx);
        snapshot
            .app()
            .db()
            .with_conn(|conn| {
                conn.execute(
                "UPDATE tracks SET path = ?1, container = 'wav', codec = 'pcm_s16le' WHERE id = ?2",
                (wav.to_str().unwrap(), ids[0]),
            )?;
                Ok(())
            })
            .unwrap();
        (snapshot.app().clone(), snapshot.tokio_handle().clone())
    });
    let edit = runtime
        .block_on(app.update_tags(rv_core::UpdateTagsInput {
            source: None,
            summary: "Metadata edit".into(),
            edits: vec![rv_core::TrackEditPlan {
                track_id: ids[0],
                fields: std::collections::BTreeMap::from([(
                    "TITLE".into(),
                    rv_core::FieldAction::Set {
                        values: vec!["Metadata edit".into()],
                    },
                )]),
                cover: None,
            }],
        }))
        .unwrap();
    assert_eq!(edit.updated_track_ids, [ids[0]]);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_last_edit_batch_id(Some(edit.batch_id), cx);
            state.reload_library(cx);
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[1]), cx);
        assert_eq!(
            window.find(format!("track-row-{}", ids[1])).focused(),
            Some(true)
        );
        window.press("alt-up", cx);
    })
    .expect("reorder");
    let moved = [ids[1], ids[0], ids[2]];
    assert_eq!(row_ids(cx, &state), moved);
    cx.update_window(window, |_, window, cx| {
        window.press("cmd-z", cx);
    })
    .expect("undo");
    assert_eq!(row_ids(cx, &state), ids);
    cx.update_window(window, |_, window, cx| {
        window.press("cmd-y", cx);
    })
    .expect("redo");
    assert_eq!(row_ids(cx, &state), moved);
    assert_eq!(metadata_undo.get(), 0);
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.last_edit_batch_id(), Some(edit.batch_id));
        let expected = [
            "library.table.reorderedUp",
            "library.table.undoneOrder",
            "library.table.redoneOrder",
        ];
        assert_eq!(
            state
                .toasts()
                .iter()
                .map(|toast| (toast.message.clone(), toast.tone))
                .collect::<Vec<_>>(),
            expected.map(|key| (state.t(key), ToastTone::Info))
        );
    });
    cx.update_window(window, |_, window, cx| window.press("cmd-z", cx))
        .unwrap();
    assert_eq!(row_ids(cx, &state), ids);
    cx.update_window(window, |_, window, cx| window.press("ctrl-y", cx))
        .unwrap();
    assert_eq!(row_ids(cx, &state), moved);
    assert_eq!(metadata_undo.get(), 0);

    cx.update_window(window, |_, window, cx| window.press("cmd-z", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        let state = state.read(cx);
        assert!(state.can_redo_playlist_order(state.active_worklist_id().unwrap()));
        assert_eq!(window.find("track-table-view").focused(), Some(true));
    })
    .unwrap();
    assert_eq!(row_ids(cx, &state), ids);
    cx.dispatch_action(window, crate::actions::EditUndo);
    assert_eq!(metadata_undo.get(), 1);
    until(cx, |cx| {
        cx.update(|cx| state.read(cx).last_edit_batch_id().is_none())
    });
    assert_eq!(row_ids(cx, &state), ids);
    let restored = app.repo().get_tracks(&ids[..1]).unwrap().remove(0);
    assert_ne!(restored.row.title.as_deref(), Some("Metadata edit"));
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, _| state.note_text_editing(true));
        window.press("cmd-shift-z", cx);
        state.update(cx, |state, cx| {
            state.note_text_editing(false);
            assert!(state.can_redo_playlist_order(state.active_worklist_id().unwrap()));
            state.open_import_dialog(crate::state::ImportDialogMode::Files, cx);
        });
        window.press("cmd-shift-z", cx);
        state.update(cx, |state, cx| {
            assert!(state.can_redo_playlist_order(state.active_worklist_id().unwrap()));
            state.close_import_dialog(cx);
        });
        window.press("ctrl-shift-z", cx);
    })
    .unwrap();
    assert_eq!(row_ids(cx, &state), moved);
}

#[gpui_kit::test]
fn playlist_reorders_and_history_cover_all_filtered_and_sorted_worklist_pages(
    cx: &mut TestAppContext,
) {
    let (window, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 1_008);
    let hidden = ids[504];
    let worklist = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state
                .app()
                .db()
                .with_conn(|conn| {
                    conn.execute("UPDATE tracks SET title = printf('Title %04d', id)", [])?;
                    conn.execute(
                        "UPDATE tracks SET container = 'wav' WHERE id = ?1",
                        [hidden],
                    )?;
                    Ok(())
                })
                .unwrap();
            let mut query = state.query().clone();
            query.offset = Some(499);
            query.limit = Some(6);
            query.sort = Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Desc,
            });
            query.filters = Some(rv_core::LibraryFilters {
                format: Some("flac".into()),
                ..Default::default()
            });
            state.set_query(query, cx);
            state.active_worklist_id().unwrap()
        })
    });
    let sorted_query = cx.update(|cx| state.read(cx).query().clone());
    let filtered = ids
        .iter()
        .copied()
        .rev()
        .filter(|&id| id != hidden)
        .collect::<Vec<_>>();
    let visible = &filtered[499..505];
    assert_eq!(row_ids(cx, &state), visible);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", visible[2]), cx);
        window.press("alt-up", cx);
    })
    .unwrap();
    let mut moved = visible.to_vec();
    moved.swap(1, 2);
    let mut moved = moved.into_iter();
    let mut expected = ids.clone();
    for id in &mut expected {
        if visible.contains(id) {
            *id = moved.next().unwrap();
        }
    }
    assert!(moved.next().is_none());
    assert_worklist_positions(cx, &state, worklist, &expected);
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).query(),
            &super::formatting::worklist_position_query(&sorted_query)
        );
    });

    let mut previous = ids.clone();
    let add_after_snapshot = |cx: &mut TestAppContext, order: &mut Vec<i64>, slot: usize| {
        cx.update(|cx| {
            let app = state.read(cx).app();
            let track = track(2000 + slot as i64, &format!("New member in slot {slot}"));
            let added = app
                .repo()
                .upsert_tracks(std::slice::from_ref(&track))
                .unwrap()
                .track_ids_by_key[&track.track_key];
            app.repo()
                .add_tracks_to_worklist(worklist, &[added])
                .unwrap();
            order.insert(slot, added);
            app.reorder_tracks(&rv_core::ReorderTracksParams {
                worklist_id: worklist,
                ordered_track_ids: order.clone(),
            })
            .unwrap();
            added
        })
    };
    let added = add_after_snapshot(cx, &mut expected, 1);
    previous.insert(1, added);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_query(sorted_query.clone(), cx));
        view.update(cx, |view, cx| view.undo_order(cx));
    });
    assert_worklist_positions(cx, &state, worklist, &previous);
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).query(),
            &super::formatting::worklist_position_query(&sorted_query)
        );
    });

    let added = add_after_snapshot(cx, &mut previous, 8);
    expected.insert(8, added);
    cx.update(|cx| view.update(cx, |view, cx| view.redo_order(cx)));
    assert_worklist_positions(cx, &state, worklist, &expected);
}

#[gpui_kit::test]
fn reorders_use_displayed_rows_and_keep_filtered_slots(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 3);
    let worklist = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state
                .app()
                .db()
                .with_conn(|conn| {
                    conn.execute(
                        "UPDATE tracks SET container = 'wav' WHERE id = ?1",
                        [ids[1]],
                    )?;
                    Ok(())
                })
                .unwrap();
            let mut query = state.query().clone();
            query.filters = Some(rv_core::LibraryFilters {
                format: Some("flac".into()),
                ..Default::default()
            });
            state.set_query(query, cx);
            state.active_worklist_id().unwrap()
        })
    });
    assert_eq!(row_ids(cx, &state), [ids[0], ids[2]]);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[2]), cx);
        window.press("alt-up", cx);
    })
    .unwrap();
    let moved = [ids[2], ids[1], ids[0]];
    assert_eq!(row_ids(cx, &state), [ids[2], ids[0]]);
    assert_worklist_positions(cx, &state, worklist, &moved);

    cx.update(|cx| {
        state.update(cx, |state, cx| state.select_tracks(ids.clone(), cx));
        view.update(cx, |view, cx| {
            view.selection_sort(ColumnId::Title, SortDir::Asc, cx)
        });
    });
    assert_worklist_positions(cx, &state, worklist, &ids);

    drop_before(cx, window, ids[2], ids[0]);
    assert_eq!(row_ids(cx, &state), [ids[2], ids[0]]);
    assert_worklist_positions(cx, &state, worklist, &moved);
}

#[gpui_kit::test]
fn reorders_use_sorted_display_and_return_to_worklist_positions(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 3);
    let reversed = [ids[2], ids[1], ids[0]];
    let worklist = cx.update(|cx| {
        let state = state.read(cx);
        let worklist = state.active_worklist_id().unwrap();
        state
            .app()
            .reorder_tracks(&rv_core::ReorderTracksParams {
                worklist_id: worklist,
                ordered_track_ids: reversed.to_vec(),
            })
            .unwrap();
        worklist
    });
    let sort_title = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.apply_header_sort_command(ColumnId::Title, Some(SortDir::Asc), cx)
            });
        });
        assert_eq!(row_ids(cx, &state), ids);
    };
    sort_title(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.select_tracks(ids.clone(), cx));
        view.update(cx, |view, cx| {
            view.selection_sort(ColumnId::Title, SortDir::Desc, cx)
        });
    });
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).query().sort,
            Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            })
        );
        assert!(state.read(cx).can_undo_playlist_order(worklist));
    });
    assert_eq!(row_ids(cx, &state), reversed);
    assert_worklist_positions(cx, &state, worklist, &reversed);

    sort_title(cx);
    drop_before(cx, window, ids[1], ids[0]);
    let dropped = [ids[1], ids[0], ids[2]];
    assert_eq!(row_ids(cx, &state), dropped);
    assert_worklist_positions(cx, &state, worklist, &dropped);

    sort_title(cx);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[2]), cx);
        window.press("alt-up", cx);
    })
    .unwrap();
    let moved = [ids[0], ids[2], ids[1]];
    assert_eq!(row_ids(cx, &state), moved);
    assert_worklist_positions(cx, &state, worklist, &moved);
}

#[gpui_kit::test]
fn stale_reorders_conflict_without_writing_or_recording_history(cx: &mut TestAppContext) {
    let (_, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 3);
    let worklist = cx.update(|cx| {
        let worklist = state.read(cx).active_worklist_id().unwrap();
        state.update(cx, |state, cx| {
            state.reorder_worklist_tracks(worklist, vec![ids[1], ids[0], ids[0]], cx);
        });
        let stale = [ids[0], ids[1], i64::MAX];
        assert!(view.update(cx, |view, cx| {
            view.commit_visible_order(
                worklist,
                &stale,
                vec![stale[2], stale[0], stale[1]],
                None,
                cx,
            )
        }));
        worklist
    });
    cx.run_until_parked();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.reorder_worklist_tracks(worklist, vec![ids[1], ids[0], i64::MAX], cx);
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(!state.can_undo_playlist_order(worklist));
        assert!(!state.worklist_order_commit_in_flight(worklist));
        assert_eq!(state.toasts().len(), 3);
        assert!(
            state
                .toasts()
                .iter()
                .all(|toast| toast.tone == ToastTone::Err)
        );
    });
    assert_worklist_positions(cx, &state, worklist, &ids);
}

#[gpui_kit::test]
fn undo_and_redo_restore_survivors_and_store_the_replaced_order(cx: &mut TestAppContext) {
    let (_, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 4);
    let [a, b, c, d] = ids.as_slice().try_into().unwrap();
    let (worklist, app) = cx.update(|cx| {
        let snapshot = state.read(cx);
        (
            snapshot.active_worklist_id().unwrap(),
            snapshot.app().clone(),
        )
    });
    let remove = |removed: i64| {
        app.remove_tracks(&rv_core::WorklistTracksParams {
            worklist_id: worklist,
            track_ids: vec![removed],
        })
        .unwrap();
    };
    cx.update(|cx| {
        assert!(view.update(cx, |view, cx| {
            view.commit_visible_order(worklist, &ids, vec![d, c, b, a], None, cx)
        }));
    });
    assert_worklist_positions(cx, &state, worklist, &[d, c, b, a]);
    remove(b);
    cx.update(|cx| view.update(cx, |view, cx| view.undo_order(cx)));
    assert_worklist_positions(cx, &state, worklist, &[a, c, d]);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            // The redo step is the order the restore replaced, read inside its transaction.
            let redo = state.pop_redo_playlist_order(worklist, vec![a, c, d], cx);
            assert_eq!(redo, Some(vec![d, c, a]));
            state
                .pop_undo_playlist_order(worklist, redo.unwrap(), cx)
                .unwrap();
        })
    });
    remove(d);
    cx.update(|cx| view.update(cx, |view, cx| view.redo_order(cx)));
    assert_worklist_positions(cx, &state, worklist, &[c, a]);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert_eq!(
                state.pop_undo_playlist_order(worklist, vec![c, a], cx),
                Some(vec![a, c]),
            );
        })
    });
}

#[gpui_kit::test]
fn failed_restore_returns_the_snapshot_to_its_stack(cx: &mut TestAppContext) {
    let (_, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 3);
    let [a, b, c] = ids.as_slice().try_into().unwrap();
    let (worklist, app) = cx.update(|cx| {
        let snapshot = state.read(cx);
        (
            snapshot.active_worklist_id().unwrap(),
            snapshot.app().clone(),
        )
    });
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.commit_visible_order(worklist, &ids, vec![c, b, a], None, cx)
        });
    });
    assert_worklist_positions(cx, &state, worklist, &[c, b, a]);
    app.db()
        .with_conn(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER block_restore BEFORE UPDATE OF position ON worklist_tracks
                 BEGIN SELECT RAISE(ABORT, 'restore blocked for test'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    cx.update(|cx| view.update(cx, |view, cx| view.undo_order(cx)));
    assert_worklist_positions(cx, &state, worklist, &[c, b, a]);
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(state.can_undo_playlist_order(worklist));
        assert!(!state.can_redo_playlist_order(worklist));
        let toast = state.toasts().last().unwrap();
        assert_eq!(toast.tone, ToastTone::Err);
        assert!(toast.message.contains("restore blocked for test"));
    });
    app.db()
        .with_conn(|conn| {
            conn.execute_batch("DROP TRIGGER block_restore")?;
            Ok(())
        })
        .unwrap();
    cx.update(|cx| view.update(cx, |view, cx| view.undo_order(cx)));
    assert_worklist_positions(cx, &state, worklist, &ids);
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(!state.can_undo_playlist_order(worklist));
        assert!(state.can_redo_playlist_order(worklist));
    });
}

#[gpui_kit::test]
fn selection_sort_commits_when_the_visible_order_already_matches(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 3);
    let (worklist, title_query) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let worklist = state.active_worklist_id().unwrap();
            state
                .app()
                .reorder_tracks(&rv_core::ReorderTracksParams {
                    worklist_id: worklist,
                    ordered_track_ids: ids.iter().rev().copied().collect(),
                })
                .unwrap();
            let mut query = state.query().clone();
            query.sort = Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Asc,
            });
            state.set_query(query.clone(), cx);
            state.select_tracks(ids.clone(), cx);
            (worklist, query)
        })
    });
    assert_eq!(row_ids(cx, &state), ids);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(
            window.find("col-header-title").description(),
            Some("Ascending")
        );
        assert_eq!(window.find("col-header-artist").description(), None);
        let status = window.find("track-table-sort-status");
        assert_eq!(status.role(), Some(gpui_kit::Role::Status));
        assert_eq!(
            status.label(),
            Some("3 tracks · sorted by Title (Ascending)")
        );
        window.right_click("col-header-title", cx);
        window.click("col-menu-selection-sort-asc", cx);
    })
    .unwrap();
    cx.run_until_parked();
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert_eq!(window.find("col-header-title").description(), None);
        assert_eq!(
            window.find("track-table-sort-status").label(),
            Some("3 tracks · sorted by # (Ascending)")
        );
    })
    .unwrap();
    assert_worklist_positions(cx, &state, worklist, &ids);
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).query(),
            &super::formatting::worklist_position_query(&title_query)
        );
    });
}

#[gpui_kit::test]
fn sorted_paste_inserts_new_tracks_in_display_order_and_keeps_off_page_slots(
    cx: &mut TestAppContext,
) {
    let (_, view, state, _) = boot(cx, 950., 500.);
    let (source, [a, b, y, z, off_page]) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let tracks = ["A", "B", "Y", "Z", "ZZ"].map(|title| track(1, title));
            let report = state.app().repo().upsert_tracks(&tracks).unwrap();
            let ids = tracks.map(|track| report.track_ids_by_key[&track.track_key]);
            let source = state.active_worklist_id().unwrap();
            assert!(state.add_tracks_to_worklist_now(source, ids.to_vec(), cx));
            (source, ids)
        })
    });
    for paged in [false, true] {
        let saved = if paged {
            vec![z, off_page, a, b]
        } else {
            vec![z, a, b]
        };
        let (worklist, query) = cx.update(|cx| {
            state.update(cx, |state, cx| {
                let worklist = state
                    .create_worklist_now(Some(format!("Paste {paged}")), None, cx)
                    .unwrap()
                    .id;
                assert!(state.add_tracks_to_worklist_now(worklist, saved.clone(), cx));
                let mut query = state.query().clone();
                query.sort = Some(SortSpec {
                    field: SortField::Title,
                    dir: SortDir::Asc,
                });
                query.limit = paged.then_some(3);
                state.set_query(query.clone(), cx);
                state.copy_tracks_to_clipboard(source, vec![y], cx);
                (worklist, query)
            })
        });
        assert_eq!(row_ids(cx, &state), [a, b, z]);
        assert_worklist_positions(cx, &state, worklist, &saved);
        cx.update(|cx| view.update(cx, |view, cx| view.paste_tracks(Some(b), cx)));
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(
                state.read(cx).query(),
                &super::formatting::worklist_position_query(&query)
            );
        });
        let expected = if paged {
            vec![a, off_page, b, y, z]
        } else {
            vec![a, b, y, z]
        };
        assert_worklist_positions(cx, &state, worklist, &expected);
        if !paged {
            assert_eq!(row_ids(cx, &state), expected);
        }
    }
}

#[gpui_kit::test]
fn sorted_paste_of_existing_tracks_keeps_saved_order_and_sort(cx: &mut TestAppContext) {
    let (_, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 3);
    let [a, b, z] = *ids.as_slice().first_chunk().unwrap();
    let (worklist, query) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let worklist = state.active_worklist_id().unwrap();
            state
                .app()
                .reorder_tracks(&rv_core::ReorderTracksParams {
                    worklist_id: worklist,
                    ordered_track_ids: vec![z, a, b],
                })
                .unwrap();
            let mut query = state.query().clone();
            query.sort = Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Asc,
            });
            state.set_query(query.clone(), cx);
            state.copy_tracks_to_clipboard(worklist, vec![a], cx);
            (worklist, query)
        })
    });
    assert_eq!(row_ids(cx, &state), [a, b, z]);
    cx.update(|cx| view.update(cx, |view, cx| view.paste_tracks(Some(b), cx)));
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(state.read(cx).query(), &query);
        assert!(!state.read(cx).can_undo_playlist_order(worklist));
    });
    assert_worklist_positions(cx, &state, worklist, &[z, a, b]);
    assert_eq!(row_ids(cx, &state), [a, b, z]);
}

#[gpui_kit::test]
fn sorted_row_drop_into_its_own_slot_keeps_saved_order_and_sort(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 3);
    let [a, b, z] = *ids.as_slice().first_chunk().unwrap();
    let (worklist, query) = cx.update(|cx| {
        let worklist = state.read(cx).active_worklist_id().unwrap();
        state
            .read(cx)
            .app()
            .reorder_tracks(&rv_core::ReorderTracksParams {
                worklist_id: worklist,
                ordered_track_ids: vec![z, a, b],
            })
            .unwrap();
        view.update(cx, |view, cx| {
            view.apply_header_sort_command(ColumnId::Title, Some(SortDir::Asc), cx)
        });
        (worklist, state.read(cx).query().clone())
    });
    assert_eq!(row_ids(cx, &state), [a, b, z]);
    drop_before(cx, window, b, b);
    cx.update(|cx| {
        assert_eq!(state.read(cx).query(), &query);
        assert!(!state.read(cx).can_undo_playlist_order(worklist));
    });
    assert_worklist_positions(cx, &state, worklist, &[z, a, b]);
    assert_eq!(row_ids(cx, &state), [a, b, z]);
}

fn drop_before(
    cx: &mut TestAppContext,
    window: gpui_kit::AnyWindowHandle,
    dragged: i64,
    before: i64,
) {
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let cell = format!("cell-title-{dragged}");
        window.click(cell.clone(), cx);
        let origin = window.find(cell).bounds().center();
        let target = window.find(format!("track-row-{before}")).bounds();
        window.drag(origin, point(origin.x, target.top() + px(2.)), cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn context_menu_actions(cx: &mut TestAppContext) {
    let (window, _view, state, hooks) = boot(cx, 980.0, 640.0);
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("shown.flac");
    std::fs::write(&file, b"flac").expect("file");
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut item = track(1, "Menu");
            item.path = file.display().to_string();
            item.track_key = "menu-track".into();
            item.has_cover = true;
            let report = state.app().repo().upsert_tracks(&[item]).expect("upsert");
            let id = *report.track_ids_by_key.get("menu-track").expect("id");
            let worklist = state.active_worklist_id().expect("worklist");
            state.add_tracks_to_worklist_now(worklist, vec![id], cx);
            vec![id]
        })
    });
    let other = cx.update(|cx| {
        let current = state.read(cx).active_worklist_id().expect("current");
        let created = state.update(cx, |state, cx| {
            state
                .create_worklist_now(Some("Dest".into()), None, cx)
                .expect("dest")
                .id
        });
        state.update(cx, |state, cx| state.select_worklist(current, cx));
        created
    });
    render(cx, window);
    let id = ids[0];
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{id}"), cx);
    })
    .expect("menu");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("track-context-menu").is_some());
        window.click("ctx-play", cx);
    })
    .expect("play");
    cx.update(|cx| {
        assert_eq!(state.read(cx).player_snapshot().track_id, Some(id));
    });

    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{id}"), cx);
        window.click("ctx-properties-edit", cx);
    })
    .expect("properties");
    cx.update(|cx| {
        assert!(state.read(cx).workspace().tabs.values().any(|tab| {
            PropertiesTabState::from_record(tab).is_some_and(|tab| tab.track_ids == [id])
        }));
    });

    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("cell-title-{id}"), cx);
        window.click("ctx-copy-cell", cx);
    })
    .expect("copy cell");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("Menu"));

    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{id}"), cx);
        window.click("ctx-copy-paths", cx);
    })
    .expect("copy paths");
    let paths = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(paths.as_deref(), Some(file.display().to_string().as_str()));

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_visible_columns(vec![ColumnId::Title, ColumnId::Format], cx);
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{id}"), cx);
        window.click("ctx-copy-tsv", cx);
    })
    .expect("copy tsv");
    let tsv = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert_eq!(tsv, "Menu\tFLAC");

    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{id}"), cx);
        window.click("ctx-reveal", cx);
    })
    .expect("reveal");
    assert_eq!(hooks.log().revealed_paths, vec![file.clone()]);

    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{id}"), cx);
        window.click("ctx-add-to-worklist", cx);
    })
    .expect("add submenu");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("ctx-add-worklist-submenu").is_some());
        window.click(format!("ctx-add-worklist-{other}"), cx);
    })
    .expect("add");
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{id}"), cx);
        window.hover("ctx-add-to-worklist", cx);
    })
    .expect("open submenu");
    // Memberships load once, off the GPUI thread, when the submenu opens.
    cx.run_until_parked();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(
            window.find(format!("ctx-add-worklist-{other}")).label(),
            Some("✓ Dest")
        );
        window.press("escape", cx);
        assert!(window.try_find("track-context-menu").is_none());
    })
    .expect("membership indicator and dismissal");
    cx.update(|cx| {
        state.update(cx, |state, cx| state.select_worklist(other, cx));
        assert!(
            state
                .read(cx)
                .tracks_page()
                .rows
                .iter()
                .any(|row| row.id == id)
        );
        state.update(cx, |state, cx| {
            state.select_tracks(vec![id], cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{id}"), cx);
        window.scroll(
            "track-context-menu",
            ScrollDelta::Pixels(point(px(0.), px(-10_000.))),
            cx,
        );
        window.render_frame(cx);
        window.click("ctx-remove-from-worklist", cx);
    })
    .expect("remove");
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            state
                .read(cx)
                .tracks_page()
                .rows
                .iter()
                .all(|row| row.id != id)
        );
    });

    cx.update(|cx| {
        let home = state.read(cx).worklists()[0].id;
        state.update(cx, |state, cx| {
            state.add_tracks_to_worklist_now(home, vec![id], cx);
            state.select_worklist(home, cx);
            state.select_tracks(vec![id], cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{id}"), cx);
        window.scroll(
            "track-context-menu",
            ScrollDelta::Pixels(point(px(0.), px(-10_000.))),
            cx,
        );
        window.render_frame(cx);
        window.click("ctx-move-to-worklist", cx);
    })
    .expect("move submenu");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("ctx-move-worklist-{other}"), cx);
    })
    .expect("move");
    cx.run_until_parked();
    cx.update(|cx| {
        let state = state.read(cx);
        let home = state.active_worklist_id().unwrap();
        assert!(
            super::test_support::worklist_rows(state.app(), home)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            super::test_support::worklist_rows(state.app(), other)
                .unwrap()
                .iter()
                .map(|row| row.id)
                .collect::<Vec<_>>(),
            [id]
        );
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_worklist(other, cx);
            state.select_tracks(vec![id], cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{id}"), cx);
        window.click("ctx-transcode-add", cx);
    })
    .expect("transcode");
    cx.update(|cx| {
        assert!(
            state
                .read(cx)
                .workspace()
                .tabs
                .values()
                .any(|tab| tab.plugin == "transcode")
        );
    });
}

#[gpui_kit::test]
fn copy_path_uses_the_clicked_track_in_a_multi_selection(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 2);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("cell-title-{}", ids[0]), cx);
        window.click_with_modifiers(format!("cell-title-{}", ids[1]), Modifiers::command(), cx);
        window.right_click(format!("cell-title-{}", ids[1]), cx);
        assert_eq!(state.read(cx).selected_track_ids(), ids);
        window.click("ctx-copy-paths", cx);
    })
    .unwrap();
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("/tmp/rv-table/Title 002.flac"),
    );
}

#[gpui_kit::test]
fn drag_payload_internal_drop_and_external_import(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 900.0, 520.0);
    let ids = seed(&state, cx, 4);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[0]), cx);
        window.click_with_modifiers(format!("track-row-{}", ids[2]), Modifiers::control(), cx);
        let origin = window
            .find(format!("track-row-{}", ids[0]))
            .bounds()
            .center();
        let target = window.find(format!("track-row-{}", ids[3])).bounds();
        let slot = point(origin.x, target.top() + px(3.));
        window.pointer_down(origin, MouseButton::Left, cx);
        window.pointer_move(
            point(origin.x + px(12.), origin.y),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(slot, Some(MouseButton::Left), cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).drop_slot, Some(3));
        assert_eq!(
            window.find("track-table-region").role(),
            Some(gpui_kit::Role::Region)
        );
        assert!(window.find("row-drag-overlay").visible());
        assert_eq!(window.find_all("row-drag-preview-item").len(), 2);
        let count = state
            .read(cx)
            .t_args("library.table.draggingCount", &[("count", "2")]);
        assert_eq!(window.find("row-drag-count").label(), Some(count.as_str()));
        assert_eq!(window.find_all("row-drop-indicator").len(), 1);
        window.pointer_up(slot, MouseButton::Left, cx);
    })
    .expect("drop in interior slot");
    assert_eq!(row_ids(cx, &state), [ids[1], ids[0], ids[2], ids[3]]);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.row_focus.focus(window, cx));
        window.press("cmd-z", cx);
    })
    .unwrap();
    assert_eq!(row_ids(cx, &state), ids);

    cx.update_window(window, |_, window, cx| {
        window.click(format!("cell-title-{}", ids[0]), cx);
        let origin = window
            .find(format!("cell-title-{}", ids[0]))
            .bounds()
            .center();
        let canvas = window.find("track-table-canvas").bounds();
        let blank = point(origin.x, canvas.bottom() - px(15.));
        window.pointer_down(origin, MouseButton::Left, cx);
        window.pointer_move(
            point(origin.x + px(12.), origin.y),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(blank, Some(MouseButton::Left), cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).drop_slot, Some(ids.len()));
        assert_eq!(window.find_all("row-drop-indicator").len(), 1);
        window.pointer_up(blank, MouseButton::Left, cx);
    })
    .expect("drop on the blank canvas");
    assert_eq!(row_ids(cx, &state), [ids[1], ids[2], ids[3], ids[0]]);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("External drop.wav");
    write_pcm_wav(&path);
    cx.update_window(window, |_, window, cx| {
        let position = window.find("track-table-canvas").bounds().center();
        window.dispatch_event(
            FileDropEvent::Entered {
                position,
                paths: ExternalPaths(std::iter::once(path.clone()).collect()),
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
    })
    .expect("external drop");
    until(cx, |cx| {
        cx.update(|cx| state.read(cx).import_dialog().report.is_some())
    });
    cx.update(|cx| {
        let state = state.read(cx);
        let report = state.import_dialog().report.as_ref().unwrap();
        assert_eq!((report.added, report.updated, report.failed), (1, 0, 0));
        assert!(state.tracks_page().rows.iter().any(|row| {
            row.path
                == rv_media::support::canonicalize(&path)
                    .unwrap()
                    .to_string_lossy()
        }));
    });
}

#[gpui_kit::test]
fn locate_scrolls_and_pulses(cx: &mut TestAppContext) {
    let (window, _view, state, _) = boot(cx, 720.0, 180.0);
    let ids = seed(&state, cx, 40);
    let target = ids[30];
    let worklist = cx.update(|cx| state.read(cx).active_worklist_id());
    render(cx, window);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.locate_track(target, worklist, cx));
    });
    render(cx, window);
    cx.update(|cx| {
        assert!(
            state
                .update(cx, |state, _| state.take_pending_locate_track_id())
                .is_none()
        );
    });
    cx.update_window(window, |_, window, _cx| {
        assert!(window.find(format!("track-row-{target}")).visible());
        assert_eq!(
            window.find(format!("track-row-{target}")).selected(),
            Some(true)
        );
        assert_eq!(window.find("track-table-view").focused(), Some(true));
        assert!(window.try_find(format!("track-locate-{target}")).is_some());
    })
    .expect("pulse");
    cx.background_executor
        .advance_clock(Duration::from_millis(1600));
    cx.run_until_parked();
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.try_find(format!("track-locate-{target}")).is_none());
    })
    .expect("pulse cleared");
    cx.update_window(window, |_, window, cx| {
        window.press("shift-pagedown", cx);
        let selected = state.read(cx).selected_track_ids();
        assert_eq!(selected.first(), Some(&target));
        assert!(selected.len() > 1);
        window.press("pageup", cx);
        assert_eq!(state.read(cx).selected_track_ids(), &[target]);
    })
    .expect("page navigation keeps keyboard focus");
}

#[gpui_kit::test]
fn shell_locate_switches_worklists_clears_filters_and_narrows_the_page(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 720., 180.);
    let ids = seed(&state, cx, 505);
    let target = ids[504];
    let library = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let library = state.active_worklist_id().unwrap();
            let mut untitled = track(505, "Title 505");
            untitled.title = None;
            untitled.path = "/tmp/rv-table/deep-needle-505.flac".into();
            state.app().repo().upsert_tracks(&[untitled]).unwrap();
            let other = state
                .create_worklist_now(Some("Other".into()), None, cx)
                .unwrap();
            state.select_worklist(other.id, cx);
            state.set_format_filter(Some("mp3".into()), cx);
            state.set_search_text("no match", cx);
            state.locate_track_from_shell(ids[503], Some(library), cx);
            assert_eq!(state.active_worklist_id(), Some(library));
            assert_eq!(state.query().text, None);
            assert_eq!(state.query().filters, None);
            assert_eq!(state.tracks_page().rows.len(), 505);
            library
        })
    });
    let assert_located = |cx: &mut TestAppContext, id| {
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            let row: ElementSnapshot = window.find(format!("track-row-{id}"));
            let rows = window.find("track-table-rows").bounds();
            assert!(row.visible() && rows.contains(&row.bounds().center()));
            assert_eq!(row.selected(), Some(true));
            assert_eq!(window.find("track-table-view").focused(), Some(true));
            assert_eq!(view.read(cx).focused_track_id, Some(id));
            assert!(window.find(format!("track-locate-{id}")).visible());
        })
        .expect("located beyond the original page");
    };
    assert_located(cx, ids[503]);

    // When an explicit sub-page limit hides rows beyond the page, locate still narrows by text/filename.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut query = state.query().clone();
            query.limit = Some(100);
            state.set_query(query, cx);
            state.locate_track_from_shell(ids[503], Some(library), cx);
            assert_eq!(state.query().text.as_deref(), Some("Title 504"));
            assert_eq!(state.selected_track_ids(), &[ids[503]]);
        });
    });
    assert_located(cx, ids[503]);

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.locate_track_from_shell(target, Some(library), cx);
            assert_eq!(state.query().text.as_deref(), Some("deep-needle-505.flac"));
            assert_eq!(state.selected_track_ids(), &[target]);
        });
    });
    assert_located(cx, target);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.locate_track_from_shell(i64::MAX, Some(library), cx);
            assert!(state.take_pending_locate_track_id().is_none());
            assert_eq!(
                state.toasts().last().unwrap().message,
                state.t("library.locate.missing")
            );
        });
    });
}

#[gpui_kit::test]
fn cross_tab_drop_moves_tracks(cx: &mut TestAppContext) {
    let state = boot_state(cx, false, |config| {
        config.shell_hooks = Some(Arc::new(HeadlessDesktopShellHooks::default()));
    });
    let table_slot = Arc::new(std::sync::Mutex::new(None));
    let table_for_window = Arc::clone(&table_slot);
    let window = cx.update(|cx| {
        let (window, _view) = gpui_kit::open_window(
            window_options(size(px(900.), px(520.))),
            cx,
            |window, cx| {
                let tabs = cx.new(|cx| ProjectTabsBar::new(state.clone(), window, cx));
                let table = cx.new(|cx| TrackTableView::new(state.clone(), window, cx));
                *table_for_window.lock().expect("table slot") = Some(table.clone());
                cx.new(|_| TabHarness { tabs, table })
            },
        )
        .expect("window");
        window
    });
    let ids = seed(&state, cx, 3);
    let source = cx.update(|cx| state.read(cx).active_worklist_id().expect("source"));
    let dest = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let created = state
                .create_worklist_now(Some("Drop".into()), None, cx)
                .expect("dest");
            assert!(state.add_tracks_to_worklist_now(created.id, vec![ids[2]], cx));
            state.select_worklist(source, cx);
            created.id
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.drag_to(
            format!("track-row-{}", ids[0]),
            format!("worklist-tab-{dest}"),
            cx,
        );
    })
    .expect("cross drop");
    assert_eq!(worklist_order(cx, &state, source), [ids[1], ids[2]]);
    assert_eq!(worklist_order(cx, &state, dest), [ids[2], ids[0]]);
    render(cx, window);
    let table = table_slot
        .lock()
        .expect("table slot")
        .clone()
        .expect("table");
    cx.update(|cx| assert!(table.read(cx).drop_slot.is_none()));
    cx.update_window(window, |_, window, _cx| {
        assert!(window.try_find("row-drop-indicator").is_none());
    })
    .expect("cross drop clears the indicator");
}

struct TabHarness {
    tabs: Entity<ProjectTabsBar>,
    table: Entity<TrackTableView>,
}

impl gpui_kit::Render for TabHarness {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        _cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        gpui_kit::div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.tabs.clone())
            .child(
                gpui_kit::div()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.table.clone()),
            )
    }
}

#[gpui_kit::test]
fn auto_size_uses_center_width_and_rtl_header_matches_rows(cx: &mut TestAppContext) {
    let viewport = 1280.0_f32;
    let (window, _view, state, _) = boot(cx, viewport, 720.0);
    seed(&state, cx, 2);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Left, true, cx);
            state.set_dock_open(DockZoneId::Right, true, cx);
            state.set_auto_size_columns(true, cx);
            state.set_locale(Locale::Ar, cx);
        });
    });
    let (left_open, left_size, right_open, right_size, columns) = cx.update(|cx| {
        let state = state.read(cx);
        let workspace = state.workspace();
        (
            workspace.docks.left.open,
            workspace.docks.left.size,
            workspace.docks.right.open,
            workspace.docks.right.size,
            state.visible_columns().to_vec(),
        )
    });
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        let docks = rv_core::resolve_dock_track_widths(
            f64::from(viewport),
            left_open,
            left_size as f64,
            right_open,
            right_size as f64,
        );
        let center = viewport - docks.left as f32 - docks.right as f32;
        let column_width: f32 = columns
            .iter()
            .map(|column| {
                window
                    .find(format!("col-header-{}", column.as_str()))
                    .bounds()
                    .size
                    .width
                    .as_f32()
            })
            .sum();
        let index = window
            .find("column-picker-trigger")
            .bounds()
            .size
            .width
            .as_f32();
        let full = (viewport - index - 16.0).max(320.0);
        assert!(
            column_width + 1.0 < full,
            "columns {column_width} should be narrower than the full viewport budget {full}"
        );
        assert!(
            index + column_width <= center + 1.0,
            "index {index} + columns {column_width} should fit center {center}"
        );
        let header = window.find("track-table-header").bounds().size.width;
        let rows = window.find("track-table-rows").bounds().size.width;
        assert_eq!(header, rows, "RTL header and row list widths differ");
    })
    .expect("dock aware columns");
}

#[gpui_kit::test]
fn narrow_columns_share_the_rtl_header_right_edge(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 1280., 520.);
    let id = seed(&state, cx, 1)[0];
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_visible_columns(vec![ColumnId::Title, ColumnId::Artist], cx);
            state.set_auto_size_columns(false, cx);
            state.set_locale(Locale::Ar, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let header = window.find("track-table-header").bounds();
        let row = window.find(format!("track-row-{id}")).bounds();
        let title = window.find("col-header-title").bounds();
        assert!(header.size.width > title.size.width * 2.);
        assert_eq!(header.right(), row.right());
        assert_eq!(
            title.right(),
            window.find(format!("cell-title-{id}")).bounds().right()
        );
        let view = view.read(cx);
        assert_eq!(
            view.column_at_x(header.right() + px(20.), true),
            Some(ColumnId::Title)
        );
        assert_eq!(
            view.column_at_x(header.left() - px(20.), true),
            Some(ColumnId::Artist)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn drop_and_resize_overlays_clear(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 980.0, 640.0);
    let ids = seed(&state, cx, 3);
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        window.drag_to(format!("track-row-{}", ids[0]), "track-table-header", cx);
        assert!(window.try_find("row-drop-indicator").is_none());
    })
    .expect("empty canvas drop");
    cx.update(|cx| assert!(view.read(cx).drop_slot.is_none()));

    cx.update_window(window, |_, window, cx| {
        let from = window
            .find(format!("track-row-{}", ids[0]))
            .bounds()
            .center();
        let to = window
            .find(format!("track-row-{}", ids[1]))
            .bounds()
            .center();
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_move(
            point(from.x + px(12.), from.y + px(6.)),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(to, Some(MouseButton::Left), cx);
    })
    .expect("arm drop");
    cx.update(|cx| assert!(view.read(cx).drop_slot.is_some()));
    cx.update_window(window, |_, window, cx| {
        assert!(!window.find_all("row-drop-indicator").is_empty());
        window.pointer_up(point(px(-40.), px(12.)), MouseButton::Left, cx);
        assert!(window.find_all("row-drop-indicator").is_empty());
    })
    .expect("cancel drag");
    cx.update(|cx| assert!(view.read(cx).drop_slot.is_none()));

    cx.update_window(window, |_, window, cx| {
        let handle = window.find("col-resize-title").bounds().center();
        window.pointer_down(handle, MouseButton::Left, cx);
    })
    .expect("arm resize");
    cx.update(|cx| assert!(view.read(cx).resize.is_some()));
    cx.update_window(window, |_, window, cx| {
        let inside = window.find("track-table-view").bounds().center();
        window.pointer_move(inside, None, cx);
    })
    .expect("release button");
    cx.update(|cx| assert!(view.read(cx).resize.is_none()));

    cx.update_window(window, |_, window, cx| {
        let handle = window.find("col-resize-title").bounds().center();
        window.pointer_down(handle, MouseButton::Left, cx);
    })
    .expect("arm resize again");
    cx.update(|cx| assert!(view.read(cx).resize.is_some()));
    cx.update_window(window, |_, window, cx| {
        window.pointer_up(point(px(-24.), px(20.)), MouseButton::Left, cx);
    })
    .expect("mouse up outside");
    cx.update(|cx| {
        assert!(view.read(cx).resize.is_none());
        assert!(view.read(cx).drop_slot.is_none());
    });
}

#[gpui_kit::test]
fn row_play_buttons_support_idle_clicks_tab_and_keyboard_without_selecting(
    cx: &mut TestAppContext,
) {
    let (window, view, state, _) = boot(cx, 980., 640.);
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    let dir = tempfile::tempdir().unwrap();
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let tracks = (1..=2)
                .map(|index| {
                    let mut item = track(index, &format!("Tone {index}"));
                    let wav = dir.path().join(format!("tone-{index}.wav"));
                    write_pcm_wav(&wav);
                    item.path = wav.display().to_string();
                    item.container = "wav".into();
                    item.codec = "pcm_s16le".into();
                    item.sample_rate = Some(48_000);
                    item.bit_depth = Some(16);
                    item.duration_ms = i64::from(PLAYBACK_FIXTURE_MS);
                    item
                })
                .collect::<Vec<_>>();
            let report = state.app().repo().upsert_tracks(&tracks).unwrap();
            let ids = tracks
                .iter()
                .map(|item| report.track_ids_by_key[&item.track_key])
                .collect::<Vec<_>>();
            let worklist = state.active_worklist_id().unwrap();
            state.add_tracks_to_worklist_now(worklist, ids.clone(), cx);
            ids
        })
    });
    cx.update(|cx| {
        crate::actions::install_workbench(&state, cx);
        crate::actions::register_app_actions(cx);
        crate::actions::bind_global_keys(cx);
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let number_visible = |window: &gpui_kit::Window, id, number: &str| {
            let path = window.find(format!("track-index-{id}")).path().to_vec();
            gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|text| {
                    text.path().starts_with(&path) && text.text() == number && text.visible()
                })
        };
        for (index, id) in ids.iter().enumerate() {
            let button = window.find(format!("track-play-{id}"));
            assert_eq!(button.role(), Some(gpui_kit::Role::Button));
            assert_eq!(button.focused(), Some(false));
            assert!(!button.visible());
            assert!(button.bounds().size.width > px(0.));
            assert!(number_visible(window, *id, &super::row_index_label(index)));
            assert_menu_semantics(
                window,
                &format!("track-play-{id}"),
                gpui_kit::Role::Button,
                true,
            );
        }
        assert!(!window.find(format!("track-play-{}", ids[0])).visible());
        assert!(state.read(cx).player_snapshot().track_id.is_none());
        let selected = state.read(cx).selected_track_ids().to_vec();
        let position = window
            .find(format!("track-play-{}", ids[0]))
            .bounds()
            .center();
        // Bypass Window::click's pointer move: exercise the transparent idle button.
        window.pointer_down(position, MouseButton::Left, cx);
        assert_eq!(
            window.find(format!("track-play-{}", ids[0])).focused(),
            Some(true)
        );
        assert!(!window.find(format!("track-play-{}", ids[1])).visible());
        assert_eq!(state.read(cx).selected_track_ids(), selected);
        assert!(state.read(cx).player_snapshot().track_id.is_none());
        window.pointer_up(position, MouseButton::Left, cx);
        assert_eq!(state.read(cx).player_snapshot().track_id, Some(ids[0]));
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Playing
        );
        assert_eq!(state.read(cx).selected_track_ids(), selected);
        assert!(window.find(format!("track-play-{}", ids[0])).visible());
        assert!(!number_visible(window, ids[0], "01"));

        window.click(format!("cell-title-{}", ids[0]), cx);
        let selected = vec![ids[0]];
        window.hover(format!("track-row-{}", ids[1]), cx);
        assert!(window.find(format!("track-play-{}", ids[1])).visible());
        assert!(!number_visible(window, ids[1], "02"));
        window.click(format!("track-play-{}", ids[1]), cx);
        assert_eq!(state.read(cx).player_snapshot().track_id, Some(ids[1]));
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Playing
        );
        assert_eq!(state.read(cx).selected_track_ids(), selected);
        assert_eq!(view.read(cx).focused_track_id, Some(ids[1]));
        assert_eq!(
            window.find(format!("track-play-{}", ids[1])).focused(),
            Some(true)
        );
        window.press("enter", cx);
        assert_eq!(state.read(cx).player_snapshot().track_id, Some(ids[1]));
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Paused
        );
        window.press("enter", cx);
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Playing
        );
        window.click(format!("track-play-{}", ids[1]), cx);
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Paused
        );

        window.hover("col-header-title", cx);
        assert!(number_visible(window, ids[0], "01"));
        assert!(!window.find(format!("track-play-{}", ids[0])).visible());
        assert!(window.find(format!("track-play-{}", ids[1])).visible());
        assert!(!number_visible(window, ids[1], "02"));
        view.update(cx, |view, cx| {
            view.focused_track_id = Some(ids[0]);
            view.row_focus.focus(window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        window.press("tab", cx);
        assert_eq!(
            window.find(format!("track-play-{}", ids[0])).focused(),
            Some(true)
        );
        assert!(window.find(format!("track-play-{}", ids[0])).visible());
        assert!(!number_visible(window, ids[0], "01"));
        assert_menu_semantics(
            window,
            &format!("track-play-{}", ids[0]),
            gpui_kit::Role::Button,
            true,
        );
        window.press("enter", cx);
        assert_eq!(state.read(cx).player_snapshot().track_id, Some(ids[0]));
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Playing
        );
        window.press("space", cx);
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Paused
        );
        window.press("space", cx);
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Playing
        );
        window.press("tab", cx);
        assert_eq!(
            window.find(format!("cover-{}-20", ids[0])).focused(),
            Some(true)
        );
        window.press("tab", cx);
        assert_eq!(
            window.find(format!("track-play-{}", ids[1])).focused(),
            Some(true)
        );
        assert_eq!(view.read(cx).focused_track_id, Some(ids[1]));
        assert_eq!(state.read(cx).selected_track_ids(), selected);
        window.press("enter", cx);
        assert_eq!(state.read(cx).player_snapshot().track_id, Some(ids[1]));
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Playing
        );
    })
    .unwrap();
    cx.update(|_| {});
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        view.read(cx).row_focus.clone().focus(window, cx);
        window.press("tab", cx);
        assert_eq!(
            window.find(format!("track-play-{}", ids[1])).focused(),
            Some(true)
        );
        window.press("shift-tab", cx);
        assert_eq!(
            window.find(format!("cover-{}-20", ids[0])).focused(),
            Some(true)
        );
        window.press("shift-tab", cx);
        assert_eq!(
            window.find(format!("track-play-{}", ids[0])).focused(),
            Some(true)
        );
        assert_eq!(view.read(cx).focused_track_id, Some(ids[0]));
        assert_eq!(state.read(cx).selected_track_ids(), &[ids[0]]);
    })
    .unwrap();
}

#[gpui_kit::test]
fn play_button_focus_routes_table_commands_without_selecting(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 900., 520.);
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    let ids = seed(&state, cx, 4);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let focus_b = |window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            window.click(format!("cell-title-{}", ids[0]), cx);
            window.press("tab", cx);
            window.press("tab", cx);
            assert_eq!(
                window.find(format!("cover-{}-20", ids[0])).focused(),
                Some(true)
            );
            window.press("tab", cx);
            assert_eq!(
                window.find(format!("track-play-{}", ids[1])).focused(),
                Some(true)
            );
            assert_eq!(view.read(cx).focused_track_id, Some(ids[1]));
            assert_eq!(view.read(cx).cursor_index(cx), Some(1));
            assert_eq!(view.read(cx).selection_anchor, Some(ids[0]));
            assert_eq!(state.read(cx).selected_track_ids(), &[ids[0]]);
        };
        for key in ["cmd-space", "ctrl-space"] {
            focus_b(window, cx);
            window.press(key, cx);
            assert_eq!(state.read(cx).selected_track_ids(), &ids[..2]);
        }
        for (key, index, preserve_selection) in [
            ("down", 2, false),
            ("up", 0, false),
            ("cmd-down", 2, true),
            ("cmd-up", 0, true),
            ("ctrl-down", 2, true),
            ("ctrl-up", 0, true),
        ] {
            focus_b(window, cx);
            window.press(key, cx);
            assert_eq!(view.read(cx).focused_track_id, Some(ids[index]), "{key}");
            assert_eq!(
                state.read(cx).selected_track_ids(),
                &[ids[if preserve_selection { 0 } else { index }]],
                "{key}"
            );
        }
        focus_b(window, cx);
        window.press("shift-down", cx);
        assert_eq!(state.read(cx).selected_track_ids(), &ids[..3]);
        focus_b(window, cx);
        window.press("tab", cx);
        assert_eq!(
            window.find(format!("cover-{}-20", ids[1])).focused(),
            Some(true)
        );
        window.press("tab", cx);
        assert_eq!(
            window.find(format!("track-play-{}", ids[2])).focused(),
            Some(true)
        );
        assert_eq!(view.read(cx).focused_track_id, Some(ids[2]));
        assert_eq!(state.read(cx).selected_track_ids(), &[ids[0]]);

        window.hover(format!("track-row-{}", ids[1]), cx);
        window.click(format!("track-play-{}", ids[1]), cx);
        assert_eq!(view.read(cx).focused_track_id, Some(ids[1]));
        assert_eq!(state.read(cx).selected_track_ids(), &[ids[0]]);
        window.press("cmd-space", cx);
        assert_eq!(state.read(cx).selected_track_ids(), &ids[..2]);
        assert_eq!(view.read(cx).focused_track_id, Some(ids[1]));
        window.press("cmd-i", cx);

        focus_b(window, cx);
        window.press("cmd-i", cx);
        focus_b(window, cx);
        window.press("f2", cx);
        assert!(
            window
                .find(format!("track-inline-title-{}", ids[1]))
                .visible()
        );
        window.press("escape", cx);

        focus_b(window, cx);
        state.update(cx, |state, cx| state.select_tracks(Vec::new(), cx));
        window.press("delete", cx);
    })
    .unwrap();
    cx.read(|cx| {
        let mut tabs: Vec<_> = state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter_map(PropertiesTabState::from_record)
            .map(|tab| tab.track_ids)
            .collect();
        tabs.sort_unstable();
        assert_eq!(tabs, [ids[..2].to_vec(), vec![ids[1]]]);
    });
    assert_eq!(row_ids(cx, &state), [ids[0], ids[2], ids[3]]);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("cell-title-{}", ids[0]), cx);
        window.press("tab", cx);
        window.press("tab", cx);
        assert_eq!(
            window.find(format!("cover-{}-20", ids[0])).focused(),
            Some(true)
        );
        window.press("tab", cx);
        assert_eq!(view.read(cx).focused_track_id, Some(ids[2]));
        window.press("backspace", cx);
    })
    .unwrap();
    // Like TS, removal prefers the existing selection, then falls back to the focused row.
    assert_eq!(row_ids(cx, &state), [ids[2], ids[3]]);
}

#[gpui_kit::test]
fn play_mouse_down_transfers_focus_without_selection_or_playback(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 900., 520.);
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("mouse-down.wav");
    write_pcm_wav(&wav);
    let ids = seed(&state, cx, 2);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut b = track(2, "Title 002");
            b.path = wav.display().to_string();
            b.duration_ms = i64::from(PLAYBACK_FIXTURE_MS);
            state.app().repo().upsert_tracks(&[b]).unwrap();
            state.reload_library(cx);
        })
    });
    render(cx, window);
    for release_outside in [false, true] {
        cx.update_window(window, |_, window, cx| {
            state.update(cx, |state, cx| state.stop_playback(cx));
            window.click(format!("cell-title-{}", ids[0]), cx);
            window.hover(format!("track-row-{}", ids[1]), cx);
            let play = format!("track-play-{}", ids[1]);
            let center = window.find(play.clone()).bounds().center();
            window.dispatch_event(
                gpui_kit::MouseDownEvent {
                    button: MouseButton::Left,
                    position: center,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(window.find(play.clone()).focused(), Some(true));
            assert_eq!(view.read(cx).focused_track_id, Some(ids[1]));
            assert_eq!(state.read(cx).selected_track_ids(), &[ids[0]]);
            assert_ne!(
                state.read(cx).player_snapshot().status,
                PlayerStatus::Playing
            );
            let outside = point(px(895.), px(510.));
            window.dispatch_event(
                gpui_kit::MouseUpEvent {
                    button: MouseButton::Left,
                    position: if release_outside { outside } else { center },
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            if release_outside {
                assert_ne!(
                    state.read(cx).player_snapshot().status,
                    PlayerStatus::Playing
                );
            } else {
                assert_eq!(state.read(cx).player_snapshot().track_id, Some(ids[1]));
                assert_eq!(
                    state.read(cx).player_snapshot().status,
                    PlayerStatus::Playing
                );
            }
            window.press("enter", cx);
            assert_eq!(state.read(cx).player_snapshot().track_id, Some(ids[1]));
            assert_eq!(
                state.read(cx).player_snapshot().status,
                if release_outside {
                    PlayerStatus::Playing
                } else {
                    PlayerStatus::Paused
                }
            );
            assert_eq!(state.read(cx).selected_track_ids(), &[ids[0]]);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn virtual_play_focus_is_released_and_recreated_after_scrolling(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 900., 520.);
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    let ids = seed(&state, cx, 250);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("cell-title-{}", ids[0]), cx)
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.scroll_handle
                .scroll_to_item(80, gpui_kit::ScrollStrategy::Top);
            cx.notify();
        });
        window.render_frame(cx);
        window.press("tab", cx);
        assert_eq!(
            window.find(format!("track-play-{}", ids[80])).focused(),
            Some(true)
        );
    })
    .unwrap();
    let old = cx
        .update_window(window, |_, window, cx| {
            let old = window.focused(cx).unwrap().downgrade();
            assert_eq!(view.read(cx).focused_track_id, Some(ids[80]));
            // Scroll directly with the play button still focused, without focusing the row.
            view.update(cx, |view, cx| {
                view.scroll_handle
                    .scroll_to_item(160, gpui_kit::ScrollStrategy::Top);
                cx.notify();
            });
            old
        })
        .unwrap();
    render(cx, window);
    render(cx, window);
    cx.run_until_parked();
    assert!(
        old.upgrade().is_none(),
        "offscreen focused keyed handle must be released"
    );
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find(format!("track-play-{}", ids[80])).is_none());
        view.update(cx, |view, cx| {
            view.scroll_handle
                .scroll_to_item(80, gpui_kit::ScrollStrategy::Top);
            cx.notify();
        });
        window.render_frame(cx);
        window.press("tab", cx);
        assert_eq!(
            window.find(format!("track-play-{}", ids[80])).focused(),
            Some(true)
        );
        assert_eq!(view.read(cx).focused_track_id, Some(ids[80]));
        assert_eq!(state.read(cx).selected_track_ids(), &[ids[0]]);
        assert!(
            old.upgrade().is_none(),
            "returning to the row creates a new handle"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn playback_toggles_loaded_track_and_toasts_when_unavailable(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 980.0, 640.0);
    let dir = tempfile::tempdir().expect("wav dir");
    let wav = dir.path().join("tone.wav");
    write_pcm_wav(&wav);
    let playable = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut item = track(1, "Tone");
            item.path = wav.display().to_string();
            item.track_key = "tone-wav".into();
            item.container = "wav".into();
            item.codec = "pcm_s16le".into();
            item.sample_rate = Some(48_000);
            item.channels = Some(2);
            item.bit_depth = Some(16);
            item.duration_ms = i64::from(PLAYBACK_FIXTURE_MS);
            let report = state.app().repo().upsert_tracks(&[item]).expect("upsert");
            let id = *report.track_ids_by_key.get("tone-wav").expect("id");
            let worklist = state.active_worklist_id().expect("worklist");
            state.add_tracks_to_worklist_now(worklist, vec![id], cx);
            id
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(view.read(cx).cursor_index(cx), None);
        view.read(cx).row_focus.clone().focus(window, cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(format!("track-row-{playable}")).focused(),
            Some(true)
        );
        window.press("enter", cx);
    })
    .expect("play");
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Playing
        );
        assert_eq!(state.read(cx).player_snapshot().track_id, Some(playable));
    });
    cx.update(|cx| state.update(cx, |state, cx| state.set_locale(Locale::Fr, cx)));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let index = window.find(format!("track-index-{playable}"));
        let transport = window.find(format!("track-play-{playable}"));
        assert_eq!(index.role(), Some(gpui_kit::Role::Cell));
        assert_eq!(transport.role(), Some(gpui_kit::Role::Button));
        assert_eq!(transport.label(), Some("Mettre en pause Tone"));
        window.press("enter", cx);
        assert_eq!(
            window.find(format!("track-play-{playable}")).label(),
            Some("Lire Tone")
        );
    })
    .expect("pause");
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Paused
        );
    });
    cx.update_window(window, |_, window, cx| {
        window.press("enter", cx);
    })
    .expect("resume");
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).player_snapshot().status,
            PlayerStatus::Playing
        );
        assert_eq!(state.read(cx).player_snapshot().track_id, Some(playable));
    });

    let (missing_id, scan_id) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut missing = track(2, "Gone");
            missing.path = wav.with_file_name("gone.flac").display().to_string();
            missing.track_key = "gone-key".into();
            let mut broken = track(3, "Broken");
            broken.path = wav.with_file_name("broken.flac").display().to_string();
            broken.track_key = "broken-key".into();
            broken.scan_error = Some("unreadable".into());
            let report = state
                .app()
                .repo()
                .upsert_tracks(&[missing.clone(), broken])
                .expect("upsert");
            let missing_id = *report.track_ids_by_key.get("gone-key").expect("missing");
            let scan_id = *report.track_ids_by_key.get("broken-key").expect("scan");
            let worklist = state.active_worklist_id().expect("worklist");
            state.add_tracks_to_worklist_now(worklist, vec![missing_id, scan_id], cx);
            state
                .app()
                .repo()
                .mark_missing_paths(&[missing.path])
                .expect("mark");
            state.reload_tracks(cx);
            (missing_id, scan_id)
        })
    });
    let unavailable = cx.update(|cx| state.read(cx).t("library.status.playUnavailable"));
    cx.update(|cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "space",
            crate::actions::SpacebarPlaybackToggle,
            None,
        )]);
    });
    render(cx, window);
    let mut toast_count = cx.update(|cx| state.read(cx).toasts().len());

    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{missing_id}"), cx);
        assert_eq!(
            window.find(format!("track-row-{missing_id}")).description(),
            Some(rv_i18n::t(Locale::Fr, "library.table.health.missingFile"))
        );
        window.press("space", cx);
        let player = state.read(cx).player_snapshot();
        assert_eq!(player.track_id, Some(playable));
        assert_eq!(player.status, PlayerStatus::Paused);
        window.press("enter", cx);
    })
    .expect("enter missing");
    toast_count = assert_unavailable(&state, cx, &unavailable, toast_count);

    cx.update_window(window, |_, window, cx| {
        window.hover(format!("track-row-{scan_id}"), cx);
        window.click(format!("track-play-{scan_id}"), cx);
    })
    .expect("index play");
    toast_count = assert_unavailable(&state, cx, &unavailable, toast_count);

    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{missing_id}"), cx);
    })
    .expect("menu");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("ctx-play", cx);
    })
    .expect("ctx play");
    let _ = assert_unavailable(&state, cx, &unavailable, toast_count);
    cx.update(|cx| {
        assert_ne!(state.read(cx).player_snapshot().track_id, Some(missing_id));
        assert_ne!(state.read(cx).player_snapshot().track_id, Some(scan_id));
    });
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{playable}"), cx);
        window.press("delete", cx);
    })
    .expect("remove worklist entry");
    assert!(!row_ids(cx, &state).contains(&playable));
    assert!(wav.is_file());
}

fn assert_unavailable(
    state: &Entity<WorkbenchState>,
    cx: &mut TestAppContext,
    message: &str,
    previous: usize,
) -> usize {
    cx.update(|cx| {
        let toasts = state.read(cx).toasts();
        assert!(
            toasts.len() > previous,
            "expected a new play-unavailable toast, still {previous}"
        );
        let toast = toasts.last().expect("toast");
        assert_eq!(toast.tone, ToastTone::Warn);
        assert_eq!(toast.message, message);
        toasts.len()
    })
}

fn rgba_png() -> Vec<u8> {
    let image: image::ImageBuffer<image::Rgba<u8>, Vec<u8>> =
        image::ImageBuffer::from_pixel(2, 2, image::Rgba([12, 34, 56, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .expect("png");
    bytes.into_inner()
}

fn write_pcm_wav(path: &std::path::Path) {
    let sample_rate = 48_000u32;
    let channels = 2u16;
    let frames = sample_rate * PLAYBACK_FIXTURE_MS / 1_000;
    let mut samples = Vec::with_capacity(frames as usize * channels as usize);
    for frame in 0..frames {
        let value = if frame % 32 < 16 { 1200i16 } else { -1200i16 };
        samples.push(value);
        samples.push(value);
    }
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(channels) * 2;
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&(channels * 2).to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("wav");
}

#[test]
fn empty_filter_detection_uses_library_view() {
    let mut query = LibraryQuery {
        view: Some(LibraryView::NeedsAttention),
        ..LibraryQuery::default()
    };
    assert!(super::formatting::view_filtered(&query));
    query.view = None;
    assert!(!super::formatting::view_filtered(&query));
}

/// Table rows once pending writes and the reloads they trigger have landed.
fn row_ids(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) -> Vec<i64> {
    cx.run_until_parked();
    cx.update(|cx| {
        state
            .read(cx)
            .tracks_page()
            .rows
            .iter()
            .map(|row| row.id)
            .collect()
    })
}

/// Manual order of `worklist_id` once pending writes have landed.
fn worklist_order(
    cx: &mut TestAppContext,
    state: &Entity<WorkbenchState>,
    worklist_id: i64,
) -> Vec<i64> {
    cx.run_until_parked();
    cx.update(|cx| super::test_support::worklist_order(state.read(cx).app(), worklist_id))
}

/// Asserts the manual order and that stored positions strictly increase. Positions are
/// spaced keys (possibly negative), never row indexes.
fn assert_worklist_positions(
    cx: &mut TestAppContext,
    state: &Entity<WorkbenchState>,
    worklist: i64,
    expected: &[i64],
) {
    cx.run_until_parked();
    let rows = cx.update(|cx| {
        state.read(cx).app().db().with_conn(|conn| {
            let mut query = conn.prepare(
                "SELECT track_id, position FROM worklist_tracks WHERE worklist_id = ?1 ORDER BY position, track_id",
            )?;
            let rows = query.query_map([worklist], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        }).unwrap()
    });
    let ids = rows.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    assert_eq!(ids, expected);
    assert!(
        rows.windows(2).all(|pair| pair[0].1 < pair[1].1),
        "positions must be distinct and increasing: {rows:?}"
    );
}

#[gpui_kit::test]
fn copy_within_worklist_keeps_existing_tracks_and_cut_moves_across_worklists(
    cx: &mut TestAppContext,
) {
    let (window, _, state, _) = boot(cx, 980.0, 640.0);
    let ids = seed(&state, cx, 4);
    let source = cx.update(|cx| state.read(cx).active_worklist_id().expect("source"));
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[0]), cx);
        window.press("cmd-c", cx);
    })
    .expect("copy");
    cx.update(|cx| {
        let clip = state.read(cx).track_clipboard().expect("clipboard").clone();
        assert_eq!(clip.mode, TrackClipboardMode::Copy);
        assert_eq!(clip.source_worklist_id, source);
        assert_eq!(clip.track_ids, vec![ids[0]]);
    });
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[2]), cx);
        window.press("cmd-v", cx);
    })
    .expect("paste");
    assert_eq!(row_ids(cx, &state), ids);
    cx.update(|cx| assert!(!state.read(cx).can_undo_playlist_order(source)));

    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[0]), cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
    })
    .expect("row menu");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("ctx-cut-tracks", cx);
    })
    .expect("menu cut");
    let dest = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state
                .create_worklist_now(Some("Paste Dest".into()), None, cx)
                .expect("dest")
                .id
        })
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| state.select_worklist(dest, cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let canvas = window.find("track-table-canvas").bounds();
        window.click_with_options(
            "track-table-canvas",
            ClickOptions::new()
                .with_button(MouseButton::Right)
                .with_offset(point(px(12.), canvas.size.height - px(8.))),
            cx,
        );
    })
    .expect("canvas menu");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("track-canvas-context-menu").is_some());
        window.click("ctx-canvas-paste-tracks", cx);
    })
    .expect("canvas paste");
    cx.update(|cx| {
        state.update(cx, |state, cx| state.select_worklist(source, cx));
    });
    assert!(row_ids(cx, &state).iter().all(|id| *id != ids[0]));
    cx.update(|cx| {
        state.update(cx, |state, cx| state.select_worklist(dest, cx));
    });
    assert_eq!(row_ids(cx, &state), vec![ids[0]]);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_worklist(source, cx);
            state.copy_tracks_to_clipboard(source, vec![ids[1]], cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{}", ids[3]), cx);
    })
    .expect("paste menu");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("ctx-copy-tracks", cx);
    })
    .expect("menu copy");
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).track_clipboard().expect("copy").track_ids,
            vec![ids[3]]
        );
    });
}

#[gpui_kit::test]
fn default_worklist_context_remove(cx: &mut TestAppContext) {
    let (window, _view, state, _) = boot(cx, 900.0, 520.0);
    let ids = seed(&state, cx, 2);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{}", ids[0]), cx);
    })
    .expect("menu");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.press("end", cx);
        window.click("ctx-remove-from-worklist", cx);
    })
    .expect("remove default");
    assert!(row_ids(cx, &state).iter().all(|id| *id != ids[0]));
}

#[gpui_kit::test]
fn external_drop_imports_into_the_active_worklist(cx: &mut TestAppContext) {
    let (window, _view, state, _) = boot(cx, 900.0, 520.0);
    let dir = tempfile::tempdir().expect("drop dir");
    let wav = dir.path().join("dropped.wav");
    write_pcm_wav(&wav);
    let active = cx.update(|cx| state.read(cx).active_worklist_id().expect("active"));
    let other = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let created = state
                .create_worklist_now(Some("Elsewhere".into()), None, cx)
                .expect("other")
                .id;
            state.select_worklist(active, cx);
            state.set_import_worklist(created, cx);
            created
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window.find("track-table-view").bounds();
        let position = bounds.center();
        window.dispatch_event(
            FileDropEvent::Entered {
                position,
                paths: ExternalPaths(std::iter::once(wav.clone()).collect()),
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
    })
    .expect("drop");
    until(cx, |cx| {
        cx.update(|cx| state.read(cx).import_dialog().report.is_some())
    });
    assert!(worklist_order(cx, &state, other).is_empty());
    cx.update(|cx| {
        let state = state.read(cx);
        let report = state.import_dialog().report.as_ref().unwrap();
        assert_eq!((report.added, report.updated, report.failed), (1, 0, 0));
        assert_eq!(state.import_dialog().error, None);
        let rows = super::test_support::worklist_rows(state.app(), active).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].path,
            rv_media::support::canonicalize(&wav)
                .unwrap()
                .to_string_lossy()
        );
        assert_eq!(state.import_dialog().target_worklist_id, Some(other));
        let toast = state.toasts().last().unwrap();
        assert_eq!(
            (toast.message.as_str(), toast.tone),
            (
                state.t("library.import.completedToastOne").as_str(),
                ToastTone::Ok
            )
        );
    });
}

#[gpui_kit::test]
fn column_order_resize_and_autofit_use_real_text(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 1100.0, 640.0);
    cx.update(|cx| view.update(cx, |view, cx| view.set_auto_size(false, cx)));
    seed(&state, cx, 2);
    render(cx, window);
    let before = cx.update(|cx| state.read(cx).visible_columns().to_vec());
    cx.update_window(window, |_, window, cx| {
        window.drag_to("col-header-title", "col-header-album", cx);
    })
    .expect("reorder");
    cx.update(|cx| {
        let visible = state.read(cx).visible_columns().to_vec();
        assert_eq!(visible, view.read(cx).column_order);
        assert_eq!(
            visible.iter().position(|column| *column == ColumnId::Title),
            before.iter().position(|column| *column == ColumnId::Album)
        );
    });

    let width_before = cx.update(|cx| state.read(cx).column_widths().clone());
    cx.update_window(window, |_, window, cx| {
        let handle = window.find("col-resize-title").bounds().center();
        window.pointer_down(handle, MouseButton::Left, cx);
        window.pointer_move(
            point(handle.x + px(48.), handle.y),
            Some(MouseButton::Left),
            cx,
        );
    })
    .expect("live resize");
    cx.update(|cx| {
        assert!(view.read(cx).resize.is_some());
        assert_eq!(state.read(cx).column_widths(), &width_before);
        assert!(state.read(cx).column_weights().is_empty());
    });
    cx.update_window(window, |_, window, cx| {
        let handle = window.find("col-resize-title").bounds().center();
        window.pointer_up(point(handle.x + px(48.), handle.y), MouseButton::Left, cx);
    })
    .expect("commit resize");
    let committed = cx.update(|cx| {
        state
            .read(cx)
            .column_widths()
            .get("title")
            .copied()
            .expect("title width")
    });
    assert!(committed > width_before.get("title").copied().unwrap_or(240));

    cx.update(|cx| {
        view.update(cx, |view, cx| view.set_auto_size(true, cx));
        assert_eq!(
            state.read(cx).column_widths().get("title"),
            Some(&committed)
        );
    });
    render(cx, window);
    let weights_before = cx.update(|cx| state.read(cx).column_weights().clone());
    let live = cx
        .update_window(window, |_, window, cx| {
            let handle = window.find("col-resize-artist").bounds().center();
            let sibling_before = window.find("col-header-title").bounds().size.width;
            window.pointer_down(handle, MouseButton::Left, cx);
            window.pointer_move(
                point(handle.x + px(140.), handle.y),
                Some(MouseButton::Left),
                cx,
            );
            window.render_frame(cx);
            let sibling_live = window.find("col-header-title").bounds().size.width;
            assert!(
                sibling_live < sibling_before,
                "{sibling_live:?} vs {sibling_before:?}"
            );
            (sibling_live, handle)
        })
        .expect("live sibling reweight");
    cx.update(|cx| assert_eq!(state.read(cx).column_weights(), &weights_before));
    cx.update_window(window, |_, window, cx| {
        window.pointer_up(point(live.1.x + px(140.), live.1.y), MouseButton::Left, cx);
        window.render_frame(cx);
        assert_eq!(window.find("col-header-title").bounds().size.width, live.0);
    })
    .expect("commit weight without snapping");
    cx.update(|cx| {
        assert!(state.read(cx).column_weights().contains_key("artist"));
        view.update(cx, |view, cx| view.set_auto_size(false, cx));
        assert_eq!(
            state.read(cx).column_widths().get("title"),
            Some(&committed)
        );
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let handle = window.find("col-resize-cover").bounds().center();
        window.pointer_down(handle, MouseButton::Left, cx);
        window.pointer_move(
            point(handle.x - px(30.), handle.y),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_up(point(handle.x - px(30.), handle.y), MouseButton::Left, cx);
    })
    .expect("cover floor");
    let cover = cx.update(|cx| {
        state
            .read(cx)
            .column_widths()
            .get("cover")
            .copied()
            .expect("cover width")
    });
    assert_eq!(cover, 36, "cover min width is 36, got {cover}");

    render(cx, window);
    let expected = cx
        .update_window(window, |_, window, cx| {
            window.click_with_options("col-resize-title", ClickOptions::new().with_count(2), cx);
            let locale = state.read(cx).locale();
            let values = state
                .read(cx)
                .tracks_page()
                .rows
                .iter()
                .map(|row| cell_text(row, ColumnId::Title, locale))
                .collect::<Vec<_>>();
            let refs = values.iter().map(String::as_str).collect::<Vec<_>>();
            let header = rv_i18n::column_label(locale, ColumnId::Title);
            let meta = rv_core::column_meta(ColumnId::Title);
            let text_system = window.text_system().clone();
            let base_font = window.text_style().font();
            let measured = rv_core::measure_column_auto_fit_width(
                header,
                &refs,
                None,
                |text, size, weight| {
                    if text.is_empty() {
                        return 0.0;
                    }
                    let sanitized = text.replace('\n', " ");
                    let mut font = base_font.clone();
                    font.weight = gpui_kit::FontWeight(f32::from(weight));
                    let run = gpui_kit::TextRun {
                        len: sanitized.len(),
                        font,
                        ..Default::default()
                    };
                    text_system
                        .shape_line(
                            gpui_kit::SharedString::from(sanitized),
                            px(size),
                            &[run],
                            None,
                        )
                        .width
                        .as_f32()
                },
            );
            measured.max(meta.min_width as f32).round() as i64
        })
        .expect("autofit");
    cx.update(|cx| {
        assert_eq!(state.read(cx).column_widths().get("title"), Some(&expected));
    });

    insert_unloaded_track(&state, cx, &"W".repeat(200));
    cx.update(|cx| state.update(cx, WorkbenchState::reload_tracks));
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.set_auto_size(true, cx));
        window.render_frame(cx);
        window.click_with_options("col-resize-title", ClickOptions::new().with_count(2), cx);
        assert!(!state.read(cx).auto_size_columns());
        assert_eq!(state.read(cx).column_widths().get("title"), Some(&520));
        assert_eq!(state.read(cx).column_widths().get("cover"), Some(&cover));
    })
    .expect("auto-fit caps long titles");
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.set_auto_size(true, cx);
            view.set_auto_size(false, cx);
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert_eq!(
            window.find("col-header-title").bounds().size.width,
            px(520.)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn header_click_cycles_asc_desc_then_worklist_position(cx: &mut TestAppContext) {
    let (window, _view, state, _) = boot(cx, 980.0, 520.0);
    seed(&state, cx, 2);
    render(cx, window);
    for (step, expected) in [
        (SortDir::Asc, SortField::Title),
        (SortDir::Desc, SortField::Title),
    ] {
        cx.update_window(window, |_, window, cx| {
            window.click("col-header-title", cx);
        })
        .expect("sort");
        cx.update(|cx| {
            let sort = state.read(cx).query().sort.expect("sort");
            assert_eq!(sort.field, expected);
            assert_eq!(sort.dir, step);
        });
    }
    cx.update_window(window, |_, window, cx| {
        window.click("col-header-title", cx);
    })
    .expect("clear sort");
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).query().sort.expect("position").field,
            SortField::WorklistPosition
        );
    });
}

#[gpui_kit::test]
fn canvas_menu_opens_below_rows_and_row_menu_wins(cx: &mut TestAppContext) {
    let (window, _view, state, _) = boot(cx, 900.0, 640.0);
    let ids = seed(&state, cx, 2);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{}", ids[0]), cx);
    })
    .expect("row menu");
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.try_find("track-context-menu").is_some());
        assert!(window.try_find("track-canvas-context-menu").is_none());
    })
    .expect("row menu wins");
    cx.update_window(window, |_, window, cx| {
        let canvas = window.find("track-table-canvas").bounds();
        window.click_with_options(
            "track-table-canvas",
            ClickOptions::new()
                .with_button(MouseButton::Right)
                .with_offset(point(px(16.), canvas.size.height - px(6.))),
            cx,
        );
    })
    .expect("canvas");
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.try_find("track-canvas-context-menu").is_some());
        assert!(window.try_find("track-context-menu").is_none());
    })
    .expect("canvas menu");
}

#[gpui_kit::test]
fn focus_cursor_moves_without_stealing_selection(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 900.0, 520.0);
    let ids = seed(&state, cx, 4);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.focus.focus(window, cx));
        window.press("down", cx);
    })
    .expect("arrow down");
    cx.update(|cx| {
        assert_eq!(view.read(cx).focused_track_id, Some(ids[0]));
        assert_eq!(state.read(cx).selected_track_ids(), &[ids[0]]);
    });
    cx.update(|cx| {
        view.update(cx, |view, _| view.focused_track_id = None);
        state.update(cx, |state, cx| state.select_tracks(Vec::new(), cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.focus.focus(window, cx));
        window.press("up", cx);
    })
    .expect("arrow up");
    cx.update(|cx| {
        assert_eq!(view.read(cx).focused_track_id, Some(*ids.last().unwrap()));
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| state.select_tracks(vec![ids[0]], cx));
        view.update(cx, |view, _| view.focused_track_id = Some(ids[0]));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.focus.focus(window, cx));
        window.press("cmd-down", cx);
    })
    .expect("focus down");
    cx.update(|cx| {
        assert_eq!(view.read(cx).focused_track_id, Some(ids[1]));
        assert_eq!(state.read(cx).selected_track_ids(), &[ids[0]]);
    });
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.try_find(format!("track-focus-{}", ids[1])).is_some());
    })
    .expect("focus indicator");
    cx.update_window(window, |_, window, cx| {
        window.press("cmd-shift-down", cx);
    })
    .expect("extend");
    cx.update(|cx| {
        assert_eq!(view.read(cx).focused_track_id, Some(ids[2]));
        let selected = state.read(cx).selected_track_ids().to_vec();
        assert!(selected.contains(&ids[0]) && selected.contains(&ids[2]));
    });
    cx.update_window(window, |_, window, cx| {
        window.press("cmd-up", cx);
    })
    .expect("focus up");
    cx.update(|cx| {
        assert_eq!(view.read(cx).focused_track_id, Some(ids[1]));
    });
    let before_space = cx.update(|cx| state.read(cx).selected_track_ids().to_vec());
    cx.update_window(window, |_, window, cx| {
        window.press("cmd-space", cx);
    })
    .expect("toggle focus");
    cx.update(|cx| {
        assert_eq!(view.read(cx).focused_track_id, Some(ids[1]));
        let selected = state.read(cx).selected_track_ids().to_vec();
        assert_ne!(selected.contains(&ids[1]), before_space.contains(&ids[1]));
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(vec![ids[0], ids[3]], cx)
        });
        view.update(cx, |view, _| view.focused_track_id = Some(ids[0]));
    });
    cx.update_window(window, |_, window, cx| {
        window.press("cmd-shift-down", cx);
        assert_eq!(
            state.read(cx).selected_track_ids(),
            &[ids[0], ids[1], ids[3]]
        );
    })
    .expect("additive range keeps disconnected selection");
}

#[gpui_kit::test]
fn selection_sort_keeps_other_slots_and_type_find_cycles(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 900., 640.);
    let ids = seed(&state, cx, 5);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[1]), cx);
        window.click_with_modifiers(format!("track-row-{}", ids[3]), Modifiers::command(), cx);
        window.right_click("col-header-title", cx);
        window.click("col-menu-selection-sort-desc", cx);
    })
    .expect("selection sort");
    assert_eq!(
        row_ids(cx, &state),
        [ids[0], ids[3], ids[2], ids[1], ids[4]]
    );

    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[0]), cx);
        for expected in [ids[0], ids[3], ids[2]] {
            let mut key = Keystroke::parse_with_os("t", cx.platform_info().os).unwrap();
            key.key_char = Some("t".into());
            window.dispatch_keystroke(key, cx);
            assert_eq!(state.read(cx).selected_track_ids(), &[expected]);
        }
        window.render_frame(cx);
        assert_eq!(
            window.find(format!("track-row-{}", ids[2])).selected(),
            Some(true)
        );
    })
    .expect("type-find cycles matching rows");
}

#[gpui_kit::test]
fn inline_cells_validate_cancel_commit_and_blur(cx: &mut TestAppContext) {
    let (window, _view, state, _) = boot(cx, 900., 520.);
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("editable.wav");
    write_pcm_wav(&wav);
    let (id, protected) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut editable = track(1, "Editable");
            editable.path = wav.to_string_lossy().into_owned();
            editable.container = "wav".into();
            editable.codec = "pcm_s16le".into();
            let mut protected = track(2, "Read only");
            protected.writable = false;
            let keys = [editable.track_key.clone(), protected.track_key.clone()];
            let report = state
                .app()
                .repo()
                .upsert_tracks(&[editable, protected])
                .unwrap();
            let ids = keys.map(|key| report.track_ids_by_key[&key]);
            state.add_tracks_to_worklist_now(state.active_worklist_id().unwrap(), ids.to_vec(), cx);
            state.set_visible_columns(
                vec![
                    ColumnId::Title,
                    ColumnId::Artist,
                    ColumnId::Year,
                    ColumnId::Format,
                ],
                cx,
            );
            (ids[0], ids[1])
        })
    });
    render(cx, window);
    let year = format!("track-inline-year-{id}");
    cx.update_window(window, |_, window, cx| {
        assert!(window.is_window_active());
        window.click(format!("cell-format-{id}"), cx);
        window.press("f2", cx);
        assert!(
            window
                .try_find(format!("track-inline-title-{id}"))
                .is_none()
        );
        window.click(format!("cell-year-{id}"), cx);
        window.press("f2", cx);
        let field: ElementSnapshot = window.find(year.clone());
        assert_eq!(field.focused(), Some(true));
        assert_eq!(field.value(), Some("1998"));
        assert_eq!(field.label(), Some("Year"));
        window.press("cmd-a", cx);
        window.input("bad year", cx);
        assert_eq!(window.find(year.clone()).value(), Some("bad year"));
        window.click(format!("cell-title-{protected}"), cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.find("track-inline-error").visible());
        assert_eq!(window.find(year.clone()).focused(), Some(true));
        assert_eq!(window.find(year.clone()).value(), Some("bad year"));
        assert_eq!(state.read(cx).last_edit_batch_id(), None);
        window.press("escape", cx);
        assert!(window.try_find(year).is_none());
        assert!(window.try_find("track-inline-error").is_none());
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.click(format!("cell-year-{protected}"), cx);
        assert_eq!(state.read(cx).selected_track_ids(), &[protected]);
        window.press("f2", cx);
        assert!(
            window
                .try_find(format!("track-inline-year-{protected}"))
                .is_none()
        );
        window.click_with_modifiers(format!("cell-title-{id}"), Modifiers::shift(), cx);
        window.press("f2", cx);
        assert_eq!(state.read(cx).selected_track_ids().len(), 2);
        assert!(
            window
                .try_find(format!("track-inline-title-{id}"))
                .is_none()
        );
        window.click(format!("cell-title-{id}"), cx);
        window.press("f2", cx);
        window.press("cmd-a", cx);
        window.input("Saved inline", cx);
        window.press("enter", cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.update(|cx| {
            state
                .read(cx)
                .tracks_page()
                .rows
                .iter()
                .any(|row| row.id == id && row.title.as_deref() == Some("Saved inline"))
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let cell = window.find(format!("cell-title-{id}"));
        assert_eq!(cell.label(), Some("Saved inline"));
        assert!(
            window
                .try_find(format!("track-inline-title-{id}"))
                .is_none()
        );
        window.click(format!("cell-artist-{id}"), cx);
        window.press("f2", cx);
        window.press("cmd-a", cx);
        window.input("Saved on blur", cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let editor = window.find(format!("track-inline-artist-{id}"));
        assert_eq!(editor.focused(), Some(true));
        assert_eq!(editor.value(), Some("Saved on blur"));
        window.click(format!("cell-year-{protected}"), cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.update(|cx| {
            state
                .read(cx)
                .tracks_page()
                .rows
                .iter()
                .any(|row| row.id == id && row.artist.as_deref() == Some("Saved on blur"))
        })
    });
    cx.update(|cx| assert_eq!(state.read(cx).selected_track_ids(), &[protected]));
}

#[gpui_kit::test]
fn cover_preview_is_focusable_before_thumbnail_decodes(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 900., 520.);
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    let track_id = seed(&state, cx, 1)[0];
    cx.update_window(window, |_, window, cx| {
        window.click(format!("cell-title-{track_id}"), cx);
        window.press("tab", cx);
        window.press("tab", cx);

        let snapshot = state.read(cx);
        let track = snapshot.track_by_id(track_id).expect("seeded track");
        assert!(track.has_cover);
        assert!(
            snapshot
                .cached_cover_image(track_id, track.cover_hash.as_deref())
                .flatten()
                .is_none(),
            "the thumbnail has not decoded"
        );
        let cover = window.find(format!("cover-{track_id}-20"));
        assert_eq!(cover.role(), Some(gpui_kit::Role::Button));
        assert_ne!(cover.disabled(), Some(true));
        assert_eq!(cover.focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn cover_click_opens_the_viewer_once(cx: &mut TestAppContext) {
    let (window, _view, state, _) = boot(cx, 900.0, 520.0);
    let png = rgba_png();
    let audio = cx.update(|cx| {
        let audio = state.read(cx).app().data_dir().join("covered.flac");
        std::fs::write(&audio, b"cover-host").expect("audio");
        audio
    });
    let track_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut item = track(1, "Covered Song");
            item.path = audio.to_string_lossy().into_owned();
            item.track_key = "covered-song".into();
            item.artist = Some("Cover Artist".into());
            item.has_cover = true;
            item.cover_hash = Some("coverhash".into());
            let report = state.app().repo().upsert_tracks(&[item]).expect("upsert");
            let id = *report.track_ids_by_key.get("covered-song").expect("id");
            let worklist = state.active_worklist_id().expect("worklist");
            state.add_tracks_to_worklist_now(worklist, vec![id], cx);
            id
        })
    });
    let meta = std::fs::metadata(&audio).expect("meta");
    let size = i64::try_from(meta.len()).unwrap();
    let mtime = meta
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let cache = cx.update(|cx| {
        state
            .read(cx)
            .app()
            .data_dir()
            .join(format!("cache/covers/cover-{track_id}-{size}-{mtime}"))
    });
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("original"), &png).unwrap();
    std::fs::write(
        cache.join("meta.json"),
        format!(
            r#"{{"version":"coverhash","mime":"image/png","sizeBytes":{}}}"#,
            png.len()
        ),
    )
    .unwrap();
    until(cx, |cx| {
        cx.update(|cx| {
            state
                .update(cx, |state, cx| {
                    state.resolve_cover_image(track_id, Some("coverhash"), cx)
                })
                .is_some()
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("cover-{track_id}-20"), cx);
    })
    .expect("cover");
    let viewer = cx.update(|cx| state.read(cx).image_viewer().clone());
    assert!(viewer.open);
    assert!(viewer.use_fallback);
    assert_eq!(viewer.title, "Covered Song");
    assert_eq!(viewer.subtitle.as_deref(), Some("Cover Artist"));
    assert_eq!(viewer.src, format!("rv-media://cover/{track_id}"));
}

#[gpui_kit::test]
fn empty_worklist_stays_centered_within_narrow_viewport(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 360.0, 420.0);
    until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            let ids = ["track-table-empty", "empty-add-files", "empty-add-folder"];
            crate::ui_tree_audit::assert_within_viewport(window, &ids);
            for id in ids {
                let bounds = window.find(id).bounds();
                assert!(
                    bounds.left() >= px(0.) && bounds.right() <= px(360.),
                    "{id}: {bounds:?}"
                );
            }
            assert!(
                (window.find("track-table-empty").bounds().center().x - px(180.)).abs() < px(1.)
            );
            window.scroll(
                "track-table-hscroll",
                ScrollDelta::Lines(point(-8., 0.)),
                cx,
            );
            crate::ui_tree_audit::assert_within_viewport(window, &ids);
            crate::ui_tree_audit::assert_no_unexpected_text_overlap(
                window,
                Some("track-table-empty"),
            );
        })
        .expect("contained empty worklist");
    }
}

#[gpui_kit::test]
fn headers_stay_mounted_for_empty_and_quoted_search(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 900.0, 520.0);
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.find("track-table-header").visible());
        assert!(window.find("track-table-empty-body").visible());
    })
    .expect("empty headers");
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.tracks_loading_override = true;
            cx.notify();
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.try_find("track-table-header").is_some());
        assert!(window.try_find("col-header-title").is_some());
        assert!(window.find("track-table-loading").visible());
        assert!(window.try_find("track-table-empty-body").is_none());
    })
    .expect("headers during loading");
    let ids = seed(&state, cx, 2);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.find("track-table-refreshing").visible());
        assert!(window.find(format!("track-row-{}", ids[0])).visible());
        assert!(window.try_find("track-table-loading").is_none());
        assert!(window.try_find("track-table-error").is_none());
    })
    .expect("rows stay visible while refreshing");
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.tracks_loading_override = false;
            cx.notify();
        });
        state.update(cx, |state, cx| state.set_search_text("zzznomatch", cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.try_find("track-table-header").is_some());
        assert!(window.try_find("track-table-rows").is_none());
        assert!(window.try_find("track-table-refreshing").is_none());
        let label = window
            .find("track-table-empty-body")
            .label()
            .unwrap_or("")
            .to_owned();
        assert!(
            label.contains("\"zzznomatch\""),
            "empty search should quote the query, got {label}"
        );
    })
    .expect("quoted search");
}

fn insert_unloaded_track(
    state: &Entity<WorkbenchState>,
    cx: &mut TestAppContext,
    title: &str,
) -> i64 {
    cx.update(|cx| {
        let state = state.read(cx);
        // Writing directly to the repository avoids publishing a library change event.
        let repo = state.app().repo();
        let item = track(1, title);
        let report = repo
            .upsert_tracks(std::slice::from_ref(&item))
            .expect("insert track");
        let id = report.track_ids_by_key[&item.track_key];
        repo.add_tracks_to_worklist(state.active_worklist_id().expect("worklist"), &[id])
            .expect("add to worklist");
        id
    })
}

#[gpui_kit::test]
fn empty_track_error_keeps_headers_and_retries(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 520.0, 520.0);
    let track_id = insert_unloaded_track(&state, cx, "New for Retry");
    assert!(row_ids(cx, &state).is_empty());
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.set_error_for_test(Some("database busy".into()), cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let header = window.find("track-table-header");
        let error = window.find("track-table-error");
        assert!(window.find("col-header-title").visible());
        assert!(header.bounds().bottom() <= error.bounds().top());
        assert_eq!(
            error.label(),
            Some(state.read(cx).t("library.error.title").as_str())
        );
        assert_eq!(
            label(window, "track-table-retry"),
            state.read(cx).t("library.error.retry")
        );
        assert!(window.try_find("track-table-empty-body").is_none());
        window.click("track-table-retry", cx);
    })
    .expect("retry empty track table");
    assert_eq!(row_ids(cx, &state), [track_id]);
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.find(format!("track-row-{track_id}")).visible());
        assert!(window.try_find("track-table-error").is_none());
        assert!(window.try_find("track-table-retry").is_none());
    })
    .expect("empty track table recovered");
}

#[gpui_kit::test]
fn stale_track_error_keeps_rows_and_retries(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 520.0, 520.0);
    let stale_id = insert_unloaded_track(&state, cx, "Cached Track");
    cx.update(|cx| {
        state.update(cx, WorkbenchState::reload_tracks);
        view.update(cx, |view, cx| {
            view.set_error_for_test(Some("database busy".into()), cx);
        });
    });
    let fresh_id = insert_unloaded_track(&state, cx, "New for Retry");
    assert_eq!(row_ids(cx, &state), [stale_id]);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let banner = window.find("track-table-stale");
        let row = window.find(format!("track-row-{stale_id}"));
        assert!(row.visible());
        assert!(banner.bounds().bottom() <= row.bounds().top());
        assert_eq!(
            banner.label(),
            Some(state.read(cx).t("library.error.stale").as_str())
        );
        assert_eq!(
            label(window, "track-table-retry"),
            state.read(cx).t("library.error.retry")
        );
        window.click("track-table-retry", cx);
    })
    .expect("retry stale track table");
    assert_eq!(row_ids(cx, &state), [stale_id, fresh_id]);
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.find(format!("track-row-{fresh_id}")).visible());
        assert!(window.try_find("track-table-stale").is_none());
        assert!(window.try_find("track-table-retry").is_none());
    })
    .expect("stale track table recovered");
}

#[gpui_kit::test]
fn track_query_failure_preserves_rows_only_for_the_loaded_worklist(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 520.0, 520.0);
    let (db, home, other) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().expect("home worklist");
            let other = state
                .create_worklist_now(None, None, cx)
                .expect("worklist")
                .id;
            (state.app().db().clone(), home, other)
        })
    });
    let other_id = insert_unloaded_track(&state, cx, "Other Retry Track");
    cx.update(|cx| state.update(cx, |state, cx| state.select_worklist(home, cx)));
    let stale_id = insert_unloaded_track(&state, cx, "Cached Retry Track");
    let loaded_page = cx.update(|cx| {
        state.update(cx, |state, cx| state.set_search_text("Retry", cx));
        state.read(cx).tracks_page().clone()
    });
    assert_eq!(row_ids(cx, &state), [stale_id]);

    db.with_conn(|conn| {
        conn.execute_batch("ALTER TABLE tracks_fts RENAME TO unavailable_tracks_fts")?;
        Ok(())
    })
    .expect("make FTS unavailable");
    cx.update(|cx| {
        state.update(cx, WorkbenchState::reload_tracks);
        let state = state.read(cx);
        let error = state.tracks_error().expect("track query failure");
        assert!(error.contains("no such table: tracks_fts"), "{error}");
        assert_eq!(state.tracks_page(), &loaded_page);
    });
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.find("track-table-stale").visible());
        assert!(window.find("track-table-retry").visible());
        assert!(window.find(format!("track-row-{stale_id}")).visible());
    })
    .expect("same worklist shows stale rows and retry");

    cx.update(|cx| {
        state.update(cx, |state, cx| state.select_worklist(other, cx));
        let state = state.read(cx);
        assert!(state.tracks_error().is_some());
        assert!(state.tracks_page().rows.is_empty());
        assert_eq!(state.tracks_page().total, 0);
    });
    render(cx, window);
    db.with_conn(|conn| {
        conn.execute_batch("ALTER TABLE unavailable_tracks_fts RENAME TO tracks_fts")?;
        Ok(())
    })
    .expect("restore FTS");
    cx.update_window(window, |_, window, cx| {
        assert!(window.find("track-table-error").visible());
        window.click("track-table-retry", cx);
    })
    .expect("retry after FTS recovery");
    assert_eq!(row_ids(cx, &state), [other_id]);
    assert!(cx.update(|cx| state.read(cx).tracks_error().is_none()));
}

#[gpui_kit::test]
fn selection_sort_folds_accents_and_compares_numeric_runs(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 900., 475.);
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let tracks = [
                "p",
                "b",
                "Ǿ",
                "á",
                "ø",
                "a",
                "o",
                "ǿ",
                "Ø",
                "Tráck 10",
                "track ٢",
                "TRA\u{301}CK 02",
                "ǽ",
                "ae",
                "ǣ",
                "Unselected",
            ]
            .map(|title| track(1, title));
            let result = state.app().repo().upsert_tracks(&tracks).unwrap();
            let ids = tracks.map(|row| result.track_ids_by_key[&row.track_key]);
            state.add_tracks_to_worklist_now(state.active_worklist_id().unwrap(), ids.to_vec(), cx);
            state.select_tracks(ids[..15].to_vec(), cx);
            ids
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.right_click("col-header-title", cx);
        window.click("col-menu-selection-sort-asc", cx);
    })
    .unwrap();
    assert_eq!(
        row_ids(cx, &state),
        [3, 5, 12, 13, 14, 1, 2, 4, 6, 7, 8, 0, 10, 11, 9, 15].map(|index| ids[index])
    );
}

#[gpui_kit::test]
fn selection_sort_uses_en_us_punctuation_and_symbol_weights(cx: &mut TestAppContext) {
    let (_, view, state, _) = boot(cx, 900., 475.);
    let titles = [
        "A-B", "A_B", "A10B", "A.B", "A2B", "AaB", "A B", "A$B", "AB", "A—B", "A–B", "A…B", "A•B",
        "A🎵B", "A★B", "A+B", "A=B", "A~B", "A©B", "A🪕B", "A₹B", "A0B",
    ];
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let tracks = titles.map(|title| track(1, title));
            let result = state.app().repo().upsert_tracks(&tracks).unwrap();
            let ids = tracks.map(|row| result.track_ids_by_key[&row.track_key]);
            state.add_tracks_to_worklist_now(state.active_worklist_id().unwrap(), ids.to_vec(), cx);
            state.select_tracks(ids.to_vec(), cx);
            ids
        })
    });
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.selection_sort(ColumnId::Title, SortDir::Asc, cx)
        })
    });
    assert_eq!(
        row_ids(cx, &state),
        [
            6, 1, 0, 10, 9, 11, 3, 12, 18, 15, 16, 17, 14, 13, 19, 7, 20, 21, 4, 2, 5, 8
        ]
        .map(|index| ids[index])
    );
}

#[gpui_kit::test]
fn row_focus_retains_boundary_selection_and_opens_keyboard_menus(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 1000., 650.);
    let ids = seed(&state, cx, 4);
    let global_playback = std::rc::Rc::new(std::cell::Cell::new(0));
    cx.update(|cx| {
        crate::actions::install_workbench(&state, cx);
        crate::actions::register_app_actions(cx);
        crate::actions::bind_global_keys(cx);
        let global_playback = global_playback.clone();
        cx.on_action(move |_: &crate::actions::SpacebarPlaybackToggle, _| {
            global_playback.set(global_playback.get() + 1);
        });
    });
    let home = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    let dest = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let target = state
                .create_worklist_now(Some("Keyboard destination".into()), None, cx)
                .unwrap()
                .id;
            state.select_worklist(home, cx);
            target
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("cell-title-{}", ids[0]), cx);
        window.click_with_modifiers(format!("cell-title-{}", ids[3]), Modifiers::shift(), cx);
        window.press("down", cx);
        assert_eq!(state.read(cx).selected_track_ids(), &ids);
        assert_eq!(
            window.find(format!("track-row-{}", ids[3])).focused(),
            Some(true)
        );
        window.click(format!("cell-title-{}", ids[3]), cx);
        window.click_with_modifiers(format!("cell-title-{}", ids[0]), Modifiers::shift(), cx);
        window.press("up", cx);
        assert_eq!(state.read(cx).selected_track_ids(), &ids);
        window.press("cmd-down", cx);
        window.press("shift-down", cx);
        assert_eq!(state.read(cx).selected_track_ids(), &[ids[1], ids[2]]);
        assert_eq!(
            window.find(format!("track-row-{}", ids[2])).focused(),
            Some(true)
        );
        window.press("shift-f10", cx);
        assert_eq!(window.find("ctx-play").focused(), Some(true));
        for _ in 0..30 {
            if window.find("ctx-move-to-worklist").focused() == Some(true) {
                break;
            }
            window.press("down", cx);
        }
        assert_eq!(window.find("ctx-move-to-worklist").focused(), Some(true));
        window.press("right", cx);
        assert_eq!(
            window.find(format!("ctx-move-worklist-{dest}")).focused(),
            Some(true)
        );
        window.press("left", cx);
        assert!(window.try_find("ctx-move-worklist-submenu").is_none());
        assert_eq!(window.find("ctx-move-to-worklist").focused(), Some(true));
        window.press("right", cx);
        window.press("space", cx);
        assert!(window.try_find("track-context-menu").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        let app = state.read(cx).app();
        assert_eq!(
            super::test_support::worklist_rows(app, home)
                .unwrap()
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            [ids[0], ids[3]]
        );
        assert_eq!(
            super::test_support::worklist_rows(app, dest)
                .unwrap()
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            [ids[1], ids[2]]
        );
        window.click("col-header-title", cx);
        window.press("enter", cx);
        assert_eq!(
            state.read(cx).query().sort,
            Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Desc
            })
        );
        window.press("shift-f10", cx);
        assert_eq!(window.find("col-menu-sort-asc").focused(), Some(true));
        window.press("space", cx);
        assert!(window.try_find("column-header-context-menu").is_none());
        assert!(view.read(cx).header_focus.is_focused(window));
        assert_eq!(
            state.read(cx).query().sort,
            Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Asc
            })
        );
        let player = state.read(cx).player_snapshot().clone();
        window.press("space", cx);
        assert_eq!(
            state.read(cx).query().sort,
            Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Desc
            })
        );
        assert_eq!(state.read(cx).player_snapshot().status, player.status);
        assert_eq!(state.read(cx).player_snapshot().track_id, player.track_id);
        assert_eq!(global_playback.get(), 0);
        window.press("right", cx);
        assert_eq!(window.find("col-header-artist").focused(), Some(true));
        window.click("column-picker-trigger", cx);
        assert!(window.find("column-header-context-menu").visible());
        assert!(state.read(cx).visible_columns().contains(&ColumnId::Artist));
        for _ in 0..20 {
            if window.find("col-menu-toggle-artist").focused() == Some(true) {
                break;
            }
            window.press("down", cx);
        }
        assert_eq!(window.find("col-menu-toggle-artist").focused(), Some(true));
        window.press("space", cx);
        assert!(!state.read(cx).visible_columns().contains(&ColumnId::Artist));
        window.press("escape", cx);
        assert!(window.try_find("column-header-context-menu").is_none());
        assert_eq!(window.find("column-picker-trigger").focused(), Some(true));
        assert_eq!(global_playback.get(), 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn rtl_starts_at_the_right_scroll_edge(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 440., 380.);
    let ids = seed(&state, cx, 2);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_auto_size_columns(false, cx);
            state.set_locale(Locale::Ar, cx);
            state.set_visible_columns(
                vec![
                    ColumnId::Title,
                    ColumnId::Artist,
                    ColumnId::Album,
                    ColumnId::Path,
                ],
                cx,
            );
            state.set_column_width(ColumnId::Title, 220, cx);
            state.set_column_width(ColumnId::Path, 450, cx);
        })
    });
    until(cx, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.update(|cx| {
            let scroll = &view.read(cx).h_scroll;
            scroll.max_offset().x > px(100.) && scroll.offset().x == -scroll.max_offset().x
        })
    });
    cx.update_window(window, |_, window, _| {
        let viewport = window.find("track-table-hscroll").bounds();
        let picker = window.find("column-picker-trigger").bounds();
        assert!((picker.right() - viewport.right()).abs() <= px(1.));
        assert!(window.find(format!("cell-title-{}", ids[0])).visible());
        assert!(picker.left() > window.find("col-header-title").bounds().left());
    })
    .unwrap();
}

#[gpui_kit::test]
fn locate_waits_for_the_requested_row_to_appear(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 900., 500.);
    let ids = seed(&state, cx, 3);
    let track = ids[1];
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.locate_track_from_shell(track, state.active_worklist_id(), cx);
            let mut query = state.query().clone();
            query.limit = Some(1);
            state.set_query(query, cx);
        });
    });
    assert_eq!(row_ids(cx, &state), [ids[0]]);
    render(cx, window);
    cx.update(|cx| {
        assert_eq!(
            view.read(cx)
                .pending_locates
                .get(&state.read(cx).active_worklist_id()),
            Some(&track)
        );
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut query = state.query().clone();
            query.limit = Some(3);
            state.set_query(query, cx);
        })
    });
    render(cx, window);
    cx.update(|cx| {
        assert!(view.read(cx).pending_locates.is_empty());
        assert_eq!(view.read(cx).located_track_id, Some(track));
    });
}

#[gpui_kit::test]
fn locate_survives_query_error_worklist_switch_and_retry(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 900., 500.);
    let ids = seed(&state, cx, 3);
    let track = ids[1];
    let (db, home, other) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Locate target".into()), None, cx)
                .unwrap()
                .id;
            state.add_tracks_to_worklist_now(other, ids.clone(), cx);
            state.select_worklist(other, cx);
            state.set_search_text("Title 002", cx);
            state.locate_track_from_shell(track, Some(other), cx);
            let db = state.app().db().clone();
            db.with_conn(|conn| {
                conn.execute_batch("ALTER TABLE tracks_fts RENAME TO unavailable_tracks_fts")?;
                Ok(())
            })
            .unwrap();
            state.reload_tracks(cx);
            assert!(
                state
                    .tracks_error()
                    .unwrap()
                    .contains("no such table: tracks_fts")
            );
            (db, home, other)
        })
    });
    let assert_queued = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(
                view.read(cx).pending_locates.get(&Some(other)),
                Some(&track)
            );
            assert_eq!(view.read(cx).pending_locates.len(), 1);
        });
    };
    assert_queued(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_worklist(home, cx);
            state.set_search_text("", cx);
            assert!(state.tracks_error().is_none());
            assert!(state.tracks_page().rows.iter().any(|row| row.id == track));
            state.locate_track_from_shell(ids[2], Some(home), cx);
            let mut query = state.query().clone();
            query.limit = Some(1);
            state.set_query(query, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(view.read(cx).pending_locates.len(), 2);
        assert_eq!(
            view.read(cx).pending_locates.get(&Some(home)),
            Some(&ids[2])
        );
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut query = state.query().clone();
            query.limit = Some(3);
            state.set_query(query, cx);
        });
    });
    render(cx, window);
    cx.update(|cx| assert_eq!(view.read(cx).located_track_id, Some(ids[2])));
    assert_queued(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_worklist(other, cx);
            state.set_search_text("Title 002", cx);
            assert!(state.tracks_error().is_some());
        });
    });
    render(cx, window);
    assert_queued(cx);
    db.with_conn(|conn| {
        conn.execute_batch("ALTER TABLE unavailable_tracks_fts RENAME TO tracks_fts")?;
        Ok(())
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.click("track-table-retry", cx)
    })
    .unwrap();
    render(cx, window);
    cx.update(|cx| {
        assert_eq!(state.read(cx).tracks_error(), None);
        assert!(view.read(cx).pending_locates.is_empty());
        assert_eq!(view.read(cx).located_track_id, Some(track));
        assert_eq!(view.read(cx).focused_track_id, Some(track));
        assert_eq!(state.read(cx).selected_track_ids(), [track]);
    });
}

#[gpui_kit::test]
fn locate_keeps_the_prior_worklist_across_a_synchronous_switch(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 900., 500.);
    let ids = seed(&state, cx, 3);
    let target = ids[1];
    let (home, other) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Other".into()), None, cx)
                .unwrap()
                .id;
            let shared = state
                .create_worklist_now(Some("Also contains the track".into()), None, cx)
                .unwrap()
                .id;
            state.add_tracks_to_worklist_now(other, vec![ids[0]], cx);
            state.add_tracks_to_worklist_now(shared, vec![target], cx);
            state.select_worklist(home, cx);
            (home, other)
        })
    });
    render(cx, window);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.locate_track_from_shell(target, Some(home), cx);
            state.select_worklist(other, cx);
        });
    });
    render(cx, window);
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(view.read(cx).pending_locates, [(Some(home), target)].into());
        assert_eq!(view.read(cx).located_track_id, None);
        state.update(cx, |state, cx| state.select_worklist(home, cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(view.read(cx).pending_locates.is_empty());
        assert_eq!(view.read(cx).focused_track_id, Some(target));
        assert!(window.find(format!("track-locate-{target}")).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn paste_uses_prior_row_focus_and_registers_only_successful_reorders(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 900., 525.);
    let ids = seed(&state, cx, 5);
    let (home, dest) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let dest = state
                .create_worklist_now(Some("Paste target".into()), None, cx)
                .unwrap()
                .id;
            assert!(state.add_tracks_to_worklist_now(dest, ids[1..4].to_vec(), cx));
            state.select_worklist(dest, cx);
            state.copy_tracks_to_clipboard(home, vec![ids[1], ids[0], ids[1]], cx);
            (home, dest)
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("cell-title-{}", ids[2]), cx);
        window.right_click(format!("cell-title-{}", ids[1]), cx);
        window.click("ctx-paste-tracks", cx);
    })
    .unwrap();
    assert_eq!(row_ids(cx, &state), [ids[1], ids[2], ids[0], ids[3]]);
    cx.update_window(window, |_, window, cx| {
        window.press("cmd-z", cx);
    })
    .unwrap();
    assert_eq!(row_ids(cx, &state), [ids[1], ids[2], ids[3], ids[0]]);
    let db = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let old_toasts = state
                .toasts()
                .iter()
                .map(|toast| toast.id)
                .collect::<Vec<_>>();
            for id in old_toasts {
                state.dismiss_toast(id, cx);
            }
            state
                .app()
                .remove_tracks(&rv_core::WorklistTracksParams {
                    worklist_id: dest,
                    track_ids: vec![ids[0]],
                })
                .unwrap();
            state.cut_tracks_to_clipboard(home, vec![ids[2], ids[4]], cx);
        });
        state.read(cx).app().db().clone()
    });
    cx.run_until_parked();
    db.with_conn(|conn| {
        conn.execute_batch(&format!(
            "CREATE TRIGGER fail_paste_cut BEFORE DELETE ON worklist_tracks
             WHEN old.worklist_id = {home} AND old.track_id = {y} BEGIN
                SELECT RAISE(ABORT, 'cut blocked for test');
             END;",
            y = ids[4],
        ))?;
        Ok(())
    })
    .unwrap();
    cx.update(|cx| view.update(cx, |view, cx| view.paste_tracks(Some(ids[2]), cx)));
    cx.run_until_parked();
    cx.update(|cx| {
        // One transaction: the failed cut also undoes the insert and the reorder.
        let state = state.read(cx);
        assert!(!state.can_undo_playlist_order(dest));
        assert_eq!(state.toasts().len(), 1);
        assert_eq!(state.toasts()[0].tone, ToastTone::Err);
        assert!(state.toasts()[0].message.contains("cut blocked for test"));
        let clipboard = state.track_clipboard().unwrap();
        assert_eq!(clipboard.mode, TrackClipboardMode::Cut);
        assert_eq!(clipboard.source_worklist_id, home);
        assert_eq!(clipboard.track_ids, [ids[2], ids[4]]);
    });
    assert_worklist_positions(cx, &state, dest, &ids[1..4]);
    assert_eq!(worklist_order(cx, &state, home), ids);

    db.with_conn(|conn| {
        conn.execute_batch("DROP TRIGGER fail_paste_cut")?;
        Ok(())
    })
    .unwrap();
    cx.update(|cx| view.update(cx, |view, cx| view.paste_tracks(Some(ids[2]), cx)));
    assert_worklist_positions(cx, &state, dest, &[ids[1], ids[2], ids[4], ids[3]]);
    assert_eq!(worklist_order(cx, &state, home), [ids[0], ids[1], ids[3]]);
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(state.can_undo_playlist_order(dest));
        assert!(state.track_clipboard().is_none());
        assert_eq!(state.toasts().last().unwrap().tone, ToastTone::Ok);
    });
}

#[gpui_kit::test]
fn mixed_paste_only_inserts_new_members_after_the_anchor(cx: &mut TestAppContext) {
    let (_, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 4);
    let [a, x, b, y] = ids.as_slice().try_into().unwrap();
    let home = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    for cut in [false, true] {
        let dest = cx.update(|cx| {
            let dest = state.update(cx, |state, cx| {
                let dest = state
                    .create_worklist_now(Some(format!("Destination {cut}")), None, cx)
                    .unwrap()
                    .id;
                state.add_tracks_to_worklist_now(dest, vec![a, x, b], cx);
                state.select_worklist(dest, cx);
                if cut {
                    state.cut_tracks_to_clipboard(home, vec![x, y], cx);
                } else {
                    state.copy_tracks_to_clipboard(home, vec![x, y], cx);
                }
                dest
            });
            view.update(cx, |view, cx| view.paste_tracks(Some(b), cx));
            dest
        });
        assert_worklist_positions(cx, &state, dest, &[a, x, b, y]);
        assert_eq!(
            worklist_order(cx, &state, home),
            if cut { vec![a, b] } else { ids.clone() }
        );
    }
}

#[gpui_kit::test]
fn failed_cut_paste_rolls_back_inserts_and_source_removals(cx: &mut TestAppContext) {
    let (_, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 5);
    let [a, x, b, y, z] = ids.as_slice().try_into().unwrap();
    let (home, dest) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let dest = state
                .create_worklist_now(Some("Paste destination".into()), None, cx)
                .unwrap()
                .id;
            state.add_tracks_to_worklist_now(dest, vec![a, x, b], cx);
            state.select_worklist(dest, cx);
            state.cut_tracks_to_clipboard(home, vec![x, y, z], cx);
            (home, dest)
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        state
            .read(cx)
            .app()
            .db()
            .with_conn(|conn| {
                conn.execute_batch(&format!(
                    "CREATE TRIGGER fail_source_cut BEFORE DELETE ON worklist_tracks
                     WHEN old.worklist_id = {home} AND old.track_id = {z}
                     BEGIN SELECT RAISE(ABORT, 'cut blocked for test'); END;"
                ))?;
                Ok(())
            })
            .unwrap();
        view.update(cx, |view, cx| view.paste_tracks(Some(x), cx));
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.track_clipboard().unwrap().track_ids, [x, y, z]);
        assert!(!state.can_undo_playlist_order(dest));
        assert!(
            state
                .toasts()
                .last()
                .unwrap()
                .message
                .contains("cut blocked for test")
        );
    });
    assert_worklist_positions(cx, &state, dest, &[a, x, b]);
    assert_worklist_positions(cx, &state, home, &ids);
}

#[gpui_kit::test]
fn column_drag_previews_scrolled_cells_and_displaces_siblings(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 855., 252.);
    let ids = seed(&state, cx, 30);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_visible_columns(vec![ColumnId::Title, ColumnId::Artist, ColumnId::Album], cx)
        });
        view.update(cx, |view, cx| {
            view.scroll_handle
                .scroll_to_item_strict(10, gpui_kit::ScrollStrategy::Top);
            cx.notify();
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let from = window.find("col-header-title").bounds();
        let artist = window.find("col-header-artist").bounds();
        let album = window.find("col-header-album").bounds();
        let artist_cell = format!("cell-artist-{}", ids[10]);
        let artist_cell_x = window.find(artist_cell.clone()).bounds().left();
        let origin = from.center();
        let drop = point(album.center().x, album.center().y + px(8.));
        window.pointer_down(origin, MouseButton::Left, cx);
        window.pointer_move(
            point(origin.x + px(12.), origin.y),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(drop, Some(MouseButton::Left), cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("col-header-artist").bounds().left(),
            artist.left() - from.size.width
        );
        assert_eq!(
            window.find("col-header-album").bounds().left(),
            album.left() - from.size.width
        );
        assert_eq!(
            window.find(artist_cell).bounds().left(),
            artist_cell_x - from.size.width
        );
        assert_eq!(
            state.read(cx).visible_columns(),
            [ColumnId::Title, ColumnId::Artist, ColumnId::Album]
        );
        let ghost = window.find("col-drag-preview");
        assert_eq!(ghost.bounds().size.width, from.size.width);
        assert_eq!(ghost.bounds().top(), from.top());
        assert_eq!(
            ghost.bounds().left(),
            drop.x - (origin.x + px(12.) - from.left())
        );
        let preview = window.within("col-drag-preview");
        assert_eq!(preview.find("col-drag-header").label(), Some("Title"));
        assert_eq!(
            preview.find(format!("col-drag-cell-{}", ids[10])).label(),
            Some("Title 011")
        );
        assert!(preview.find(format!("col-drag-cell-{}", ids[11])).visible());
        assert!(
            preview
                .try_find(format!("col-drag-cell-{}", ids[0]))
                .is_none()
        );
        let table = window.find("track-table-hscroll").bounds();
        for (x, expected_left, over) in [
            (table.left() - px(20.), table.left(), ColumnId::Title),
            (
                table.right() + px(20.),
                table.right() - from.size.width,
                ColumnId::Album,
            ),
        ] {
            window.pointer_move(point(x, drop.y), Some(MouseButton::Left), cx);
            window.render_frame(cx);
            let ghost = window.find("col-drag-preview").bounds();
            assert_eq!(ghost.left(), expected_left);
            assert!(ghost.left() >= table.left() && ghost.right() <= table.right());
            assert_eq!(view.read(cx).column_drag, Some((ColumnId::Title, over)));
        }
        let outside = point(table.right() + px(20.), drop.y);
        assert!(!table.contains(&outside));
        window.pointer_up(outside, MouseButton::Left, cx);
        window.render_frame(cx);
        assert!(window.try_find("col-drag-preview").is_none());
        assert_eq!(
            state.read(cx).visible_columns(),
            [ColumnId::Artist, ColumnId::Album, ColumnId::Title]
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn drag_scroll_recomputes_slot_without_a_new_pointer_move(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 840., 210.);
    let ids = seed(&state, cx, 40);
    render(cx, window);
    let (slot, bottom) = cx
        .update_window(window, |_, window, cx| {
            let origin = window
                .find(format!("cell-title-{}", ids[0]))
                .bounds()
                .center();
            let rows = window.find("track-table-rows").bounds();
            let bottom = point(origin.x, rows.bottom() - px(3.));
            window.pointer_down(origin, MouseButton::Left, cx);
            window.pointer_move(
                point(origin.x + px(12.), origin.y),
                Some(MouseButton::Left),
                cx,
            );
            window.pointer_move(bottom, Some(MouseButton::Left), cx);
            (view.read(cx).drop_slot.expect("initial slot"), bottom)
        })
        .unwrap();
    until(cx, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.update(|cx| view.read(cx).drop_slot.is_some_and(|next| next > slot))
    });
    let slot = cx
        .update_window(window, |_, window, cx| {
            let slot = view.read(cx).drop_slot.unwrap();
            assert!(slot > 1);
            window.pointer_up(bottom, MouseButton::Left, cx);
            assert!(view.read(cx).drop_slot.is_none());
            slot
        })
        .unwrap();
    assert_eq!(
        row_ids(cx, &state),
        insertion_reorder(&ids, &ids[..1], slot)
    );
}

#[gpui_kit::test]
async fn inline_drafts_finish_when_query_columns_or_locate_change(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 1000., 550.);
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("inline-draft.wav");
    write_pcm_wav(&source);
    let other = insert_unloaded_track(&state, cx, "Locate target");
    let id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut row = track(100, "Draft title");
            row.path = source.display().to_string();
            row.container = "wav".into();
            row.codec = "pcm_s16le".into();
            let report = state
                .app()
                .repo()
                .upsert_tracks(std::slice::from_ref(&row))
                .unwrap();
            let id = report.track_ids_by_key[&row.track_key];
            assert!(state.add_tracks_to_worklist_now(
                state.active_worklist_id().unwrap(),
                vec![id],
                cx
            ));
            state.set_visible_columns(vec![ColumnId::Title, ColumnId::Artist, ColumnId::Album], cx);
            id
        })
    });
    render(cx, window);
    let edit = |cx: &mut TestAppContext, column: &str, value: &str| {
        cx.update_window(window, |_, window, cx| {
            window.click(format!("cell-{column}-{id}"), cx);
            window.press("f2", cx);
            window.press("cmd-a", cx);
            window.input(value, cx);
        })
        .unwrap();
    };
    let observe_finish = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            assert!(view.read(cx).editor.is_some());
            let (sender, receiver) = futures::channel::oneshot::channel();
            let mut sender = Some(sender);
            let subscription = cx.observe(&view, move |view, cx| {
                let view = view.read(cx);
                if (view.editor.is_none() || view.inline_error().is_some())
                    && let Some(sender) = sender.take()
                {
                    let _ = sender.send(());
                }
            });
            (subscription, receiver)
        })
    };
    let assert_tag = |cx: &mut TestAppContext, key: &str, value: &str| {
        cx.run_until_parked();
        render(cx, window);
        cx.update(|cx| {
            let saved = state
                .read(cx)
                .app()
                .repo()
                .get_tracks(&[id])
                .unwrap()
                .remove(0);
            assert_eq!(
                saved.tags.get(key).map(Vec::as_slice),
                Some([value.to_owned()].as_slice())
            );
            assert!(view.read(cx).editor.is_none());
        });
    };

    edit(cx, "title", "Committed through search");
    let (_subscription, done) = observe_finish(cx);
    cx.update(|cx| state.update(cx, |state, cx| state.set_search_text("does not exist", cx)));
    render(cx, window);
    done.await.unwrap();
    assert_tag(cx, "TITLE", "Committed through search");
    cx.update(|cx| state.update(cx, |state, cx| state.set_search_text("", cx)));
    render(cx, window);

    edit(cx, "artist", "Committed through column hide");
    let (_subscription, done) = observe_finish(cx);
    cx.update(|cx| state.update(cx, |state, cx| state.toggle_column(ColumnId::Artist, cx)));
    render(cx, window);
    done.await.unwrap();
    assert_tag(cx, "ARTIST", "Committed through column hide");
    edit(cx, "album", "Committed through locate");
    let (_subscription, done) = observe_finish(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.locate_track_from_shell(other, None, cx)
        })
    });
    render(cx, window);
    done.await.unwrap();
    assert_tag(cx, "ALBUM", "Committed through locate");
    cx.update(|cx| assert_eq!(view.read(cx).located_track_id, Some(other)));
}

#[gpui_kit::test]
fn visible_inline_cells_keep_validation_and_backend_errors_after_query_changes(
    cx: &mut TestAppContext,
) {
    let (window, view, state, _) = boot(cx, 925., 500.);
    let id = insert_unloaded_track(&state, cx, "Visible editable track");
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_visible_columns(vec![ColumnId::Title, ColumnId::Year], cx);
            state.reload_tracks(cx);
        })
    });
    let submit = |cx: &mut TestAppContext, column: &str, value: &str| {
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window.click(format!("cell-{column}-{id}"), cx);
            window.press("f2", cx);
            window.press("cmd-a", cx);
            window.input(value, cx);
            window.press("enter", cx);
        })
        .unwrap();
    };
    let assert_draft = |cx: &mut TestAppContext, column: &str, value: &str, error: &str| {
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            assert_eq!(
                window.find(format!("track-inline-{column}-{id}")).value(),
                Some(value)
            );
            assert_eq!(view.read(cx).inline_error(), Some(error));
            assert_eq!(state.read(cx).last_edit_batch_id(), None);
        })
        .unwrap();
    };

    submit(cx, "year", "bad year");
    let invalid = cx.update(|cx| view.read(cx).inline_error().unwrap().to_owned());
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_search_text("Visible editable", cx)
        })
    });
    assert_eq!(row_ids(cx, &state), [id]);
    assert_draft(cx, "year", "bad year", &invalid);
    cx.update_window(window, |_, window, cx| window.press("escape", cx))
        .unwrap();

    submit(cx, "title", "Backend rejected draft");
    until(cx, |cx| {
        cx.update(|cx| view.read(cx).inline_error().is_some())
    });
    let rejected = cx.update(|cx| view.read(cx).inline_error().unwrap().to_owned());
    assert!(
        rejected.contains("Audio file does not exist on disk"),
        "{rejected}"
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut query = state.query().clone();
            query.sort = Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Desc,
            });
            state.set_query(query, cx);
        })
    });
    assert_draft(cx, "title", "Backend rejected draft", &rejected);
}

fn assert_menu_semantics(window: &gpui_kit::Window, id: &str, role: gpui_kit::Role, enabled: bool) {
    let item = window.find(SharedString::from(id.to_owned()));
    assert_eq!(item.role(), Some(role), "{id}");
    assert_eq!(item.disabled(), (!enabled).then_some(true), "{id}");
    if window.is_a11y_active() {
        let tree: serde_json::Value = serde_json::from_str(
            &window
                .debug_a11y_tree_json()
                .expect("active accessibility tree"),
        )
        .unwrap();
        let node = tree["nodes"]
            .as_object()
            .unwrap()
            .values()
            .find(|node| {
                node["aria"]["label"].as_str() == item.label()
                    && node["aria"]["role"] == format!("{role:?}")
            })
            .unwrap_or_else(|| panic!("missing accessibility node for {id}: {tree}"));
        if item.focused() == Some(true) {
            let focus = tree["gpui_focus"]
                .as_str()
                .expect("focused accessibility node");
            assert_eq!(
                tree["nodes"][focus]["accesskit_id"], node["accesskit_id"],
                "{id}"
            );
        }
        let actions = node["aria"]["on_action"].as_array();
        if role == gpui_kit::Role::Button {
            assert!(item.focused().is_some(), "{id} must bind a focus handle");
            assert!(
                actions.is_some_and(|actions| actions.iter().any(|action| action == "Focus")),
                "{id} must be focusable in the accessibility tree: {node}"
            );
        }
        assert_eq!(
            actions.is_some_and(|actions| actions.iter().any(|action| action == "Click")),
            enabled,
            "{id}: {node}"
        );
    }
}

#[gpui_kit::test]
fn menu_clicks_expose_accessibility_actions_and_invoke_once(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 1000., 900.);
    let ids = seed(&state, cx, 1);
    let (home, dest) = cx.update(|cx| {
        let home = state.read(cx).active_worklist_id().unwrap();
        let dest = state.update(cx, |state, cx| {
            state
                .create_worklist_now(Some("Destination".into()), None, cx)
                .unwrap()
                .id
        });
        state.update(cx, |state, cx| state.select_worklist(home, cx));
        (home, dest)
    });
    render(cx, window);
    let toast_count_and_item = cx
        .update_window(window, |_, window, cx| {
            window.right_click(format!("cell-title-{}", ids[0]), cx);
            assert_menu_semantics(window, "ctx-copy-cell", gpui_kit::Role::MenuItem, true);
            assert_menu_semantics(window, "ctx-play", gpui_kit::Role::MenuItem, true);
            let before = state.read(cx).toasts().len();
            let position = window.find("ctx-copy-cell").bounds().center();
            window.pointer_down(position, MouseButton::Left, cx);
            assert_eq!(
                state.read(cx).toasts().len(),
                before,
                "mouse-down only starts the click"
            );
            assert!(view.read(cx).row_menu.is_some());
            window.pointer_up(position, MouseButton::Left, cx);
            assert_eq!(state.read(cx).toasts().len(), before + 1);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().unwrap(),
                "Title 001"
            );
            assert!(view.read(cx).row_menu.is_none());

            window.right_click(format!("cell-title-{}", ids[0]), cx);
            assert_menu_semantics(
                window,
                "ctx-add-to-worklist",
                gpui_kit::Role::MenuItem,
                true,
            );
            assert_eq!(window.find("ctx-add-to-worklist").expanded(), Some(false));
            window.click("ctx-add-to-worklist", cx);
            assert_eq!(window.find("ctx-add-to-worklist").expanded(), Some(true));
            let item = format!("ctx-add-worklist-{dest}");
            assert_menu_semantics(window, &item, gpui_kit::Role::MenuItem, true);
            let before = state.read(cx).toasts().len();
            window.click(SharedString::from(item.clone()), cx);
            (before, item)
        })
        .unwrap();
    let (before, item) = toast_count_and_item;
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        assert_eq!(state.read(cx).toasts().len(), before + 1);
        assert_eq!(
            super::test_support::worklist_rows(state.read(cx).app(), dest)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            super::test_support::worklist_rows(state.read(cx).app(), home)
                .unwrap()
                .len(),
            1
        );

        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.hover("ctx-add-to-worklist", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        assert_menu_semantics(window, &item, gpui_kit::Role::MenuItem, false);
        window.click(SharedString::from(item), cx);
        assert!(view.read(cx).row_menu.is_some());
        window.press("escape", cx);

        window.right_click("col-header-title", cx);
        assert_menu_semantics(window, "col-menu-sort-desc", gpui_kit::Role::MenuItem, true);
        window.click("col-menu-sort-desc", cx);
        assert_eq!(
            state.read(cx).query().sort,
            Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Desc
            })
        );
        assert!(view.read(cx).header_menu.is_none());
        window.right_click("col-header-title", cx);
        assert_menu_semantics(
            window,
            "col-menu-auto-size",
            gpui_kit::Role::MenuItemCheckBox,
            true,
        );
        assert_eq!(window.find("col-menu-auto-size").checked(), Some(true));
        let position = window.find("col-menu-auto-size").bounds().center();
        window.pointer_down(position, MouseButton::Left, cx);
        assert!(state.read(cx).auto_size_columns());
        window.pointer_up(position, MouseButton::Left, cx);
        assert!(
            !state.read(cx).auto_size_columns(),
            "one gesture must toggle exactly once"
        );
        assert_eq!(window.find("col-menu-auto-size").checked(), Some(false));
        window.click("col-menu-auto-size", cx);
        assert!(state.read(cx).auto_size_columns());
    })
    .unwrap();
}

#[gpui_kit::test]
fn disabled_menu_items_are_inert_and_skipped_by_keyboard(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 1000., 1000.);
    let ids = seed(&state, cx, 1);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_query(
                LibraryQuery {
                    sort: None,
                    ..state.query().clone()
                },
                cx,
            );
        })
    });
    render(cx, window);
    let before = cx
        .update_window(window, |_, window, cx| {
            window.right_click(format!("track-row-{}", ids[0]), cx);
            for id in ["ctx-paste-tracks", "ctx-undo-edit"] {
                assert_menu_semantics(window, id, gpui_kit::Role::MenuItem, false);
                window.click(id, cx);
                assert!(view.read(cx).row_menu.is_some());
            }
            window.press("home", cx);
            for _ in 0..30 {
                if window.find("ctx-copy-tracks").focused() == Some(true) {
                    break;
                }
                window.press("down", cx);
            }
            assert_eq!(window.find("ctx-copy-tracks").focused(), Some(true));
            window.press("down", cx);
            assert_eq!(window.find("ctx-copy-cell").focused(), Some(true));
            window.press("end", cx);
            assert_eq!(
                window.find("ctx-remove-from-worklist").focused(),
                Some(true)
            );
            window.click("ctx-add-to-worklist", cx);
            assert_menu_semantics(
                window,
                "ctx-add-worklist-empty",
                gpui_kit::Role::MenuItem,
                false,
            );
            window.click("ctx-add-worklist-empty", cx);
            window.press("down", cx);
            window.press("enter", cx);
            assert_eq!(view.read(cx).submenu, Some(super::MenuSubmenu::Add));
            assert!(view.read(cx).row_menu.is_some());
            window.press("escape", cx);
            window.press("escape", cx);

            let canvas = window.find("track-table-canvas").bounds();
            window.click_with_options(
                "track-table-canvas",
                ClickOptions::new()
                    .with_button(MouseButton::Right)
                    .with_offset(point(px(16.), canvas.size.height - px(6.))),
                cx,
            );
            assert_menu_semantics(
                window,
                "ctx-canvas-paste-tracks",
                gpui_kit::Role::MenuItem,
                false,
            );
            assert!(
                view.read(cx).menu_focus.is_focused(window),
                "canvas initially focused: {:?}",
                window.focused(cx)
            );
            window.click("ctx-canvas-paste-tracks", cx);
            assert!(
                view.read(cx).menu_focus.is_focused(window),
                "canvas lost focus: {:?}",
                window.focused(cx)
            );
            window.press("end", cx);
            assert_eq!(window.find("ctx-canvas-new-worklist").focused(), Some(true));
            assert!(view.read(cx).canvas_menu.is_some());
            assert_menu_semantics(
                window,
                "ctx-canvas-new-worklist",
                gpui_kit::Role::MenuItem,
                true,
            );
            let before = state.read(cx).worklists().len();
            window.click("ctx-canvas-new-worklist", cx);
            assert!(view.read(cx).canvas_menu.is_none());
            before
        })
        .unwrap();
    // The worklist is created off the GPUI thread.
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        assert_eq!(state.read(cx).worklists().len(), before + 1);
        window.render_frame(cx);

        window.right_click("col-header-title", cx);
        assert_menu_semantics(
            window,
            "col-menu-clear-sort",
            gpui_kit::Role::MenuItem,
            false,
        );
        window.click("col-menu-clear-sort", cx);
        assert!(view.read(cx).header_menu.is_some());
        window.press("home", cx);
        window.press("down", cx);
        window.press("down", cx);
        assert_eq!(window.find("col-menu-auto-fit").focused(), Some(true));
        for modified in [false, true] {
            if modified {
                state.update(cx, |state, cx| {
                    let mut library = state.settings().library.clone();
                    library.columns = vec![ColumnId::Title];
                    library.auto_size_columns = true;
                    library.column_widths.insert("title".into(), 420);
                    library.column_weights.insert("title".into(), 2);
                    state.patch_settings(
                        rv_core::SettingsPatch {
                            library: Some(Some(library)),
                            ..Default::default()
                        },
                        cx,
                    );
                });
                view.update(cx, |view, _| view.column_order.reverse());
                window.render_frame(cx);
                window.right_click("col-header-title", cx);
            }
            assert_menu_semantics(window, "col-menu-reset", gpui_kit::Role::MenuItem, true);
            window.scroll(
                "column-header-context-menu",
                ScrollDelta::Pixels(point(px(0.), px(-1000.))),
                cx,
            );
            window.click("col-menu-reset", cx);
            assert!(view.read(cx).header_menu.is_none());
            assert!(window.try_find("column-header-context-menu").is_none());
            assert_eq!(state.read(cx).visible_columns(), rv_core::CORE_COLUMN_IDS);
            assert_eq!(view.read(cx).column_order, rv_core::CORE_COLUMN_IDS);
            assert!(state.read(cx).auto_size_columns());
            assert!(state.read(cx).column_widths().is_empty());
            assert!(state.read(cx).column_weights().is_empty());
        }
        window.right_click("col-header-title", cx);
        window.press("home", cx);
        window.press("down", cx);
        window.press("down", cx);
        assert_eq!(window.find("col-menu-auto-fit").focused(), Some(true));
        window.press("escape", cx);
        state.update(cx, |state, cx| {
            state.set_visible_columns(vec![ColumnId::Title], cx)
        });
        window.render_frame(cx);
        window.right_click("col-header-title", cx);
        assert_menu_semantics(
            window,
            "col-menu-toggle-title",
            gpui_kit::Role::MenuItemCheckBox,
            false,
        );
        assert_eq!(window.find("col-menu-toggle-title").checked(), Some(true));
        assert_eq!(window.find("col-menu-toggle-artist").checked(), Some(false));
        window.click("col-menu-toggle-title", cx);
        assert_eq!(state.read(cx).visible_columns(), &[ColumnId::Title]);
        window.press("home", cx);
        for _ in 0..20 {
            if window.find("col-menu-auto-size").focused() == Some(true) {
                break;
            }
            window.press("down", cx);
        }
        window.press("down", cx);
        assert_eq!(window.find("col-menu-toggle-cover").focused(), Some(true));
        window.press("down", cx);
        assert_eq!(window.find("col-menu-toggle-artist").focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn disabled_submenu_never_expands_or_receives_keyboard_cursor(cx: &mut TestAppContext) {
    use super::context_menu::{MenuEntry, menu_frame, submenu_row};
    use rv_ui_kit::components::MonoMenuRow;

    struct Probe(Entity<TrackTableView>);
    impl gpui_kit::Render for Probe {
        fn render(
            &mut self,
            window: &mut gpui_kit::Window,
            cx: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            self.0.update(cx, |table, cx| {
                let theme = theme::MonoTheme::resolve(rv_core::ThemePreference::Dark, true);
                menu_frame(
                    "disabled-submenu-menu",
                    theme,
                    window,
                    table,
                    cx.entity(),
                    vec![
                        submenu_row(
                            cx,
                            "disabled-submenu",
                            "Unavailable submenu".into(),
                            false,
                            theme,
                            super::MenuSubmenu::Move,
                            Some(
                                rv_ui_kit::components::AnchoredPopover::new(
                                    "disabled-submenu-popover",
                                    theme,
                                )
                                .open(true),
                            ),
                        ),
                        MenuEntry::command(
                            MonoMenuRow::new("enabled-after-submenu", "Enabled command", theme)
                                .tab_stop(false),
                            true,
                            |table, _, cx| {
                                table.submenu_cursor += 1;
                                cx.notify();
                            },
                        ),
                    ],
                )
            })
        }
    }
    let (_, view, _, _) = boot(cx, 800., 600.);
    let probe = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            view.update(cx, |table, cx| table.menu_focus.focus(window, cx));
            cx.new(|_| Probe(view.clone()))
        })
        .unwrap()
        .0
    });
    render(cx, probe);
    cx.update_window(probe, |_, window, cx| {
        assert_menu_semantics(window, "disabled-submenu", gpui_kit::Role::MenuItem, false);
        assert_eq!(window.find("disabled-submenu").expanded(), Some(false));
        window.hover("disabled-submenu", cx);
        window.click("disabled-submenu", cx);
        assert_eq!(view.read(cx).submenu, None);
        window.press("home", cx);
        window.press("down", cx);
        assert_eq!(window.find("enabled-after-submenu").focused(), Some(true));
        window.press("enter", cx);
        assert_eq!(view.read(cx).submenu_cursor, 1);
        window.press("space", cx);
        assert_eq!(view.read(cx).submenu_cursor, 2);
        assert_eq!(view.read(cx).submenu, None);
        window.click("enabled-after-submenu", cx);
        assert_eq!(view.read(cx).submenu_cursor, 3);
    })
    .unwrap();
}

#[gpui_kit::test]
fn arabic_menus_mirror_submenus_indicators_and_start_alignment(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 1600., 1100.);
    let ids = seed(&state, cx, 2);
    let other = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Destination".into()), None, cx)
                .unwrap()
                .id;
            state.add_tracks_to_worklist_now(other, vec![ids[0]], cx);
            state.select_worklist(home, cx);
            other
        })
    });
    for locale in [Locale::EnUs, Locale::Ar] {
        let rtl = locale == Locale::Ar;
        let before = cx
            .update_window(window, |_, window, cx| {
                state.update(cx, |state, cx| state.set_locale(locale, cx));
                window.render_frame(cx);
                window.right_click(format!("cell-title-{}", ids[0]), cx);
                let before = window.find("track-context-menu").bounds();
                let row = window.find("ctx-play").bounds();
                let label = window.within("ctx-play").find("label").bounds();
                let icon = window.within("ctx-play").find("icon").bounds();
                if rtl {
                    assert!(label.right() < icon.left());
                    assert!((row.right() - icon.right() - px(10.)).abs() <= px(1.5));
                } else {
                    assert!(icon.right() < label.left());
                    assert!(
                        (icon.left() - row.left() - px(10.)).abs() <= px(1.5),
                        "row={row:?} icon={icon:?} label={label:?}"
                    );
                }
                window.hover("ctx-add-to-worklist", cx);
                before
            })
            .unwrap();
        // The membership indicator appears once the submenu's background count lands.
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let main = window.find("track-context-menu").bounds();
            let submenu = window.find("ctx-add-worklist-submenu").bounds();
            if rtl {
                assert!(main.left() - submenu.right() >= px(4.));
                assert_eq!(
                    main.right(),
                    before.right(),
                    "opening a submenu preserves the main menu anchor"
                );
            } else {
                assert!(submenu.left() - main.right() >= px(4.));
                assert_eq!(main.left(), before.left());
            }
            let label = window.within("ctx-add-to-worklist").find("label").bounds();
            let chevron = window
                .within("ctx-add-to-worklist")
                .find("submenu-chevron")
                .bounds();
            assert_eq!(chevron.center().x < label.center().x, rtl);
            let id = format!("ctx-add-worklist-{other}");
            let indicator = window.within(id.clone()).find("icon").bounds();
            let label = window.within(id).find("label").bounds();
            assert_eq!(indicator.center().x > label.center().x, rtl);
            window.press("escape", cx);
            window.right_click("col-header-title", cx);
            let row = window.find("col-menu-auto-fit").bounds();
            let auto_fit_indicator = window
                .within("col-menu-auto-fit")
                .find("indicator")
                .bounds();
            let label = window.within("col-menu-auto-fit").find("label").bounds();
            let inset = if rtl {
                row.right() - auto_fit_indicator.right()
            } else {
                auto_fit_indicator.left() - row.left()
            };
            assert!(
                (inset - px(10.)).abs() <= px(1.5),
                "{locale:?}: {row:?} {auto_fit_indicator:?}"
            );
            assert_eq!(auto_fit_indicator.center().x > label.center().x, rtl);
            let indicator = window
                .within("col-menu-toggle-title")
                .find("indicator")
                .bounds();
            let toggle_label = window
                .within("col-menu-toggle-title")
                .find("label")
                .bounds();
            assert_eq!(indicator.center().x > toggle_label.center().x, rtl);
            if rtl {
                assert!(
                    (label.right() - toggle_label.right()).abs() <= px(1.),
                    "{locale:?}: {label:?} vs {toggle_label:?}"
                );
            } else {
                assert!(
                    (label.left() - toggle_label.left()).abs() <= px(1.),
                    "{locale:?}: {label:?} vs {toggle_label:?}"
                );
            }
            let group = window.find("col-menu-default-group").bounds();
            let label = window
                .within("col-menu-default-group")
                .find("label")
                .bounds();
            let inset = if rtl {
                group.right() - label.right()
            } else {
                label.left() - group.left()
            };
            assert!(
                (inset - window.rem_size() * 0.5).abs() <= px(1.),
                "{locale:?}: {group:?} {label:?}"
            );
            window.press("escape", cx);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn pasting_tracks_into_same_worklist_does_not_show_success_toast_when_noop(
    cx: &mut TestAppContext,
) {
    let (_, view, state, _) = boot(cx, 950., 500.);
    let ids = seed(&state, cx, 3);
    let before = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.copy_tracks_to_clipboard(state.active_worklist_id().unwrap(), ids.clone(), cx);
            state.toasts().len()
        })
    });
    cx.update(|cx| view.update(cx, |view, cx| view.paste_tracks(None, cx)));
    cx.update(|cx| assert_eq!(state.read(cx).toasts().len(), before));
}

#[gpui_kit::test]
fn shift_click_cmd_click_and_shift_down_preserve_and_extend_selection(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 960., 520.);
    let ids = seed(&state, cx, 5);
    render(cx, window);

    // Clicking Row 2 then pressing Shift+Down extends [ids[1], ids[2]] without clearing Row 2.
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[1]), cx);
        window.press("shift-down", cx);
        assert_eq!(
            state.read(cx).selected_track_ids(),
            &[ids[1], ids[2]],
            "Shift+Down from Row 2 must extend selection to [Row 2, Row 3]"
        );
        assert_eq!(
            window.find(format!("track-row-{}", ids[1])).selected(),
            Some(true)
        );
        assert_eq!(
            window.find(format!("track-row-{}", ids[2])).selected(),
            Some(true)
        );
        assert_eq!(view.read(cx).focused_track_id, Some(ids[2]));

        window.press("shift-down", cx);
        assert_eq!(state.read(cx).selected_track_ids(), &ids[1..=3]);
        window.press("shift-up", cx);
        assert_eq!(state.read(cx).selected_track_ids(), &ids[1..=2]);
    })
    .unwrap();

    // Holding Shift or Cmd at MouseDown must be honored even if released before MouseUp.
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[0]), cx);
        let target_pos = window
            .find(format!("track-row-{}", ids[2]))
            .bounds()
            .center();
        let dispatch_mods =
            |window: &mut gpui_kit::Window, modifiers: Modifiers, cx: &mut gpui_kit::App| {
                window.dispatch_event(
                    gpui_kit::ModifiersChangedEvent {
                        modifiers,
                        capslock: window.capslock(),
                    }
                    .to_platform_input(),
                    cx,
                );
            };
        dispatch_mods(window, Modifiers::shift(), cx);
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: MouseButton::Left,
                position: target_pos,
                modifiers: Modifiers::shift(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        dispatch_mods(window, Modifiers::default(), cx);
        window.dispatch_event(
            gpui_kit::MouseUpEvent {
                button: MouseButton::Left,
                position: target_pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            state.read(cx).selected_track_ids(),
            &ids[..=2],
            "Shift+Click must preserve range even if Shift is released before mouse-up"
        );

        let toggle_mods = Modifiers::secondary_key(cx);
        let toggle_pos = window
            .find(format!("track-row-{}", ids[4]))
            .bounds()
            .center();
        dispatch_mods(window, toggle_mods, cx);
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: MouseButton::Left,
                position: toggle_pos,
                modifiers: toggle_mods,
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        dispatch_mods(window, Modifiers::default(), cx);
        window.dispatch_event(
            gpui_kit::MouseUpEvent {
                button: MouseButton::Left,
                position: toggle_pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            state.read(cx).selected_track_ids(),
            &[ids[0], ids[1], ids[2], ids[4]],
            "Cmd+Click must toggle-add even if Cmd is released before mouse-up"
        );
        window.click_with_modifiers(format!("track-row-{}", ids[1]), toggle_mods, cx);
        assert_eq!(
            state.read(cx).selected_track_ids(),
            &[ids[0], ids[2], ids[4]],
            "Cmd+Click must toggle-remove a selected row"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn health_default_width_is_compact_and_headers_omit_internal_ax_help(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 1280., 760.);
    let ids = seed(&state, cx, 2);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_auto_size_columns(true, cx));
    });
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        let health_header = window.find("col-header-health");
        assert!(
            health_header.bounds().size.width <= px(92.),
            "auto-sized health column should stay compact (<=92px), got {:?}",
            health_header.bounds().size.width
        );
        assert!(
            matches!(health_header.description(), None | Some("")),
            "unsortable header must not leak internal alignment/none AXHelp: {:?}",
            health_header.description()
        );
        let title_header = window.find("col-header-title");
        assert!(
            matches!(title_header.description(), None | Some("")),
            "unsorted header must not expose literal 'none' in AXHelp: {:?}",
            title_header.description()
        );
        let first = ids[0];
        let title_cell = window.find(format!("cell-title-{first}"));
        assert!(
            matches!(title_cell.description(), None | Some("")),
            "data cell must not expose internal alignment string in AXHelp: {:?}",
            title_cell.description()
        );
        let _ = cx;
    })
    .unwrap();
}

#[gpui_kit::test]
fn column_header_menu_items_align_labels_with_consistent_gutter(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 1280., 760.);
    let _ = seed(&state, cx, 3);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_auto_size_columns(false, cx));
    });
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        window.right_click("col-header-title", cx);
        let mut label_x = |menu_id: &'static str| {
            window
                .within(menu_id)
                .find("label")
                .bounds()
                .origin
                .x
                .as_f32()
        };
        let sort_x = label_x("col-menu-sort-asc");
        let fit_x = label_x("col-menu-auto-fit");
        let auto_x = label_x("col-menu-auto-size");
        let col_x = label_x("col-menu-toggle-title");
        let reset_x = label_x("col-menu-reset");
        assert!(
            (sort_x - fit_x).abs() < 0.5
                && (fit_x - auto_x).abs() < 0.5
                && (auto_x - col_x).abs() < 0.5
                && (col_x - reset_x).abs() < 0.5,
            "all column menu item labels must share one left gutter: sort={sort_x}, fit={fit_x}, auto={auto_x}, col={col_x}, reset={reset_x}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn selection_set_and_row_index_caches_preserve_arc_identity_until_changed(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 1200., 600.);
    let ids = seed(&state, cx, 40);
    render(cx, window);

    let (sel_rev0, tracks_rev0, row_ids0, sel_set0) = cx.update(|cx| {
        let snapshot = state.read(cx);
        for (expected_idx, &id) in ids.iter().enumerate() {
            assert_eq!(snapshot.track_index_by_id(id), Some(expected_idx));
        }
        assert_eq!(snapshot.track_index_by_id(-999), None);
        (
            snapshot.selection_revision(),
            snapshot.tracks_revision(),
            Arc::clone(snapshot.track_row_ids()),
            Arc::clone(snapshot.selected_track_id_set()),
        )
    });
    assert_eq!(row_ids0.as_ref(), ids.as_slice());
    assert!(sel_set0.is_empty());

    // Rendering / scrolling / hovering must not churn selection or row-id Arcs.
    cx.update_window(window, |_, window, cx| {
        window.hover(format!("track-row-{}", ids[5]), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let snapshot = state.read(cx);
        assert_eq!(snapshot.selection_revision(), sel_rev0);
        assert_eq!(snapshot.tracks_revision(), tracks_rev0);
        assert!(Arc::ptr_eq(&row_ids0, snapshot.track_row_ids()));
        assert!(Arc::ptr_eq(&sel_set0, snapshot.selected_track_id_set()));
    });

    // Cmd+A updates selection_revision and produces an Arc<HashSet<i64>> with all 40 IDs.
    cx.update_window(window, |_, window, cx| {
        window.click("track-table-view", cx);
        window.press("cmd-a", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let (sel_rev1, sel_set1) = cx.update(|cx| {
        let snapshot = state.read(cx);
        assert!(snapshot.selection_revision() > sel_rev0);
        assert_eq!(snapshot.tracks_revision(), tracks_rev0);
        assert!(Arc::ptr_eq(&row_ids0, snapshot.track_row_ids()));
        assert_eq!(snapshot.selected_track_id_set().len(), 40);
        for id in &ids {
            assert!(snapshot.selected_track_id_set().contains(id));
        }
        (
            snapshot.selection_revision(),
            Arc::clone(snapshot.selected_track_id_set()),
        )
    });

    // Subsequent render keeps the exact same Arc<HashSet<i64>> pointer.
    render(cx, window);
    cx.update(|cx| {
        let snapshot = state.read(cx);
        assert_eq!(snapshot.selection_revision(), sel_rev1);
        assert!(Arc::ptr_eq(&sel_set1, snapshot.selected_track_id_set()));
    });
}

#[test]
fn row_display_cache_matches_cell_text_and_reuses_arc_across_scrolls() {
    use super::formatting::{MAX_ROW_DISPLAY_CACHE, RowDisplayCache};

    let mut base = rv_core::TrackRow {
        id: 42,
        title: Some("Midnight Blue".into()),
        artist: Some("Kenny Burrell".into()),
        album: Some("Midnight Blue".into()),
        album_artist: Some("Kenny Burrell".into()),
        codec: "flac".into(),
        container: "flac".into(),
        duration_ms: 245_000,
        bitrate: Some(1678),
        sample_rate: Some(48_000),
        bit_depth: Some(24),
        channels: Some(2),
        genre: Some("Jazz".into()),
        has_cover: true,
        cover_hash: Some("deadbeef".into()),
        missing: false,
        scan_error: false,
        year: Some(1963),
        track_no: Some(1),
        track_total: Some(7),
        disc_no: Some(1),
        disc_total: Some(1),
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size_bytes: 11_953_766,
        mtime: 1,
        added_at: "2026-01-15T12:00:00Z".into(),
        writable: true,
        path: "/music/midnight.flac".into(),
    };
    let mut empty = base.clone();
    empty.id = 43;
    empty.title = None;
    empty.artist = Some("  ".into());
    empty.album = None;
    empty.album_artist = None;
    empty.codec.clear();
    empty.container.clear();
    empty.duration_ms = 0;
    empty.bitrate = None;
    empty.sample_rate = None;
    empty.bit_depth = None;
    empty.genre = None;
    empty.has_cover = false;
    empty.missing = true;
    empty.year = None;
    empty.track_no = None;
    empty.disc_no = None;
    empty.size_bytes = 0;
    empty.added_at.clear();
    empty.writable = false;

    let mut cue_aac = base.clone();
    cue_aac.id = 44;
    cue_aac.container = "m4a".into();
    cue_aac.codec = "aac".into();
    cue_aac.cue_path = Some("/music/album.cue".into());
    cue_aac.duration_ms = 3_661_000;
    cue_aac.size_bytes = 2_147_483_648;

    let rows = [base.clone(), empty, cue_aac];
    let mut cache = RowDisplayCache::default();

    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cache.prepare(1, locale, rows.len());
        for (idx, row) in rows.iter().enumerate() {
            let first = cache.get_or_insert(idx, row, locale);
            let second = cache.get_or_insert(idx, row, locale);
            assert!(Arc::ptr_eq(&first, &second));
            for col in ColumnId::ALL {
                assert_eq!(
                    first.cell(col).as_ref(),
                    cell_text(row, col, locale),
                    "mismatch for col={col:?} locale={locale:?}"
                );
            }
            assert_eq!(first.health_issue, summarize_health(row, locale).issue);
        }
    }

    // Revision bump invalidates stale formatted values.
    cache.prepare(1, Locale::EnUs, 1);
    let old_entry = cache.get_or_insert(0, &base, Locale::EnUs);
    base.duration_ms = 300_000;
    cache.prepare(2, Locale::EnUs, 1);
    let new_entry = cache.get_or_insert(0, &base, Locale::EnUs);
    assert!(!Arc::ptr_eq(&old_entry, &new_entry));
    assert_eq!(new_entry.cell(ColumnId::Duration).as_ref(), "5:00");

    // Resident cache stays bounded across 1,500 scrolled rows.
    let total = MAX_ROW_DISPLAY_CACHE + 500;
    cache.prepare(3, Locale::EnUs, total);
    for idx in 0..total {
        base.id = idx as i64 + 1;
        let _ = cache.get_or_insert(idx, &base, Locale::EnUs);
    }
    assert!(cache.resident_len() <= MAX_ROW_DISPLAY_CACHE);
}

#[test]
fn insertion_would_change_matches_insertion_reorder_exhaustively() {
    use super::formatting::insertion_would_change;

    let order = [10, 20, 30, 40, 50];
    for mask in 0..(1_usize << order.len()) {
        let dragged = order
            .iter()
            .enumerate()
            .filter_map(|(i, id)| ((mask & (1 << i)) != 0).then_some(*id))
            .collect::<Vec<_>>();
        for slot in 0..=order.len() + 1 {
            let expected = insertion_reorder(&order, &dragged, slot) != order;
            assert_eq!(
                insertion_would_change(&order, &dragged, slot),
                expected,
                "mismatch for dragged={dragged:?} slot={slot}"
            );
        }
    }
    // Exercise >8 dragged items path (HashSet fallback).
    let long_order: Vec<i64> = (1..=12).collect();
    let long_dragged: Vec<i64> = (2..=11).collect();
    for slot in 0..=long_order.len() {
        assert_eq!(
            insertion_would_change(&long_order, &long_dragged, slot),
            insertion_reorder(&long_order, &long_dragged, slot) != long_order
        );
    }
}

#[gpui_kit::test]
fn status_badges_display_without_opening_properties(cx: &mut TestAppContext) {
    let (window, _, state, _) = boot(cx, 1200., 600.);
    let cue_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut cue = track(1, "Cue Track");
            cue.cue_path = Some("/tmp/album.cue".into());
            cue.writable = false;
            let other = track(2, "Healthy Track");
            let report = state
                .app()
                .repo()
                .upsert_tracks(&[cue.clone(), other.clone()])
                .expect("upsert");
            let cue_id = report.track_ids_by_key[&cue.track_key];
            let other_id = report.track_ids_by_key[&other.track_key];
            let worklist = state.active_worklist_id().expect("worklist");
            state.add_tracks_to_worklist_now(worklist, vec![cue_id, other_id], cx);
            state.set_visible_columns(
                vec![
                    ColumnId::Title,
                    ColumnId::Format,
                    ColumnId::Health,
                    ColumnId::Duration,
                ],
                cx,
            );
            state.select_tracks(vec![other_id], cx);
            cue_id
        })
    });
    render(cx, window);

    cx.update_window(window, |_, window, _| {
        let format_pill = window.find(format!("format-{cue_id}"));
        assert!(format_pill.bounds().size.height <= px(20.0));
        assert_eq!(format_pill.label(), Some("CUE·FLAC"));
    })
    .unwrap();

    cx.update_window(window, |_, window, cx| {
        for badge in [
            format!("cue-badge-{cue_id}"),
            format!("readonly-badge-{cue_id}"),
            format!("health-{cue_id}"),
        ] {
            let snapshot = window.find(badge.clone());
            assert!(snapshot.visible());
            assert!(snapshot.label().is_some_and(|label| !label.is_empty()));
            assert_ne!(snapshot.role(), Some(gpui_kit::Role::Button));
            window.click(badge, cx);
        }
    })
    .unwrap();
    cx.read(|cx| {
        assert!(
            state
                .read(cx)
                .workspace()
                .tabs
                .values()
                .all(|tab| tab.plugin != "properties")
        );
        assert_eq!(state.read(cx).selected_track_ids(), &[cue_id]);
    });
}

#[gpui_kit::test]
fn cached_resolved_widths_skips_recompute_on_steady_renders_and_scrolls(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 1100.0, 640.0);
    cx.update(|cx| view.update(cx, |view, cx| view.set_auto_size(false, cx)));
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let tracks = (1..=1050)
                .map(|index| {
                    let mut item = track(index, &format!("Scroll Track {index:04}"));
                    if index % 10 == 0 {
                        item.cue_path = Some(format!("/tmp/rv-table/disc-{index}.cue"));
                        item.writable = false;
                    }
                    item
                })
                .collect::<Vec<_>>();
            let report = state.app().repo().upsert_tracks(&tracks).expect("upsert");
            let ids = tracks
                .iter()
                .filter_map(|item| report.track_ids_by_key.get(&item.track_key).copied())
                .collect::<Vec<_>>();
            let worklist = state.active_worklist_id().expect("worklist");
            state.add_tracks_to_worklist_now(worklist, ids.clone(), cx);
            ids
        })
    });
    until(cx, |cx| {
        cx.read(|cx| state.read(cx).tracks_page().rows.len() == 1050)
    });

    render(cx, window);
    let baseline = cx.read(|cx| view.read(cx).resolved_width_recomputes_for_test());
    assert!(baseline >= 1);

    // Scrolling through 1,050 tracks and re-rendering frames must not recompute widths.
    for row_index in [0_usize, 300, 700, 1020, 400] {
        cx.update(|cx| {
            view.update(cx, |table, cx| {
                table
                    .scroll_handle
                    .scroll_to_item(row_index, gpui_kit::ScrollStrategy::Top);
                cx.notify();
            });
        });
        render(cx, window);
    }
    assert_eq!(
        cx.read(|cx| view.read(cx).resolved_width_recomputes_for_test()),
        baseline,
        "steady-state renders and 1,000+ track scrolling must reuse cached resolved widths"
    );

    // Verify bottom-of-list row & badges painted cleanly when scrolled to row 1020..1049.
    cx.update(|cx| {
        view.update(cx, |table, cx| {
            table
                .scroll_handle
                .scroll_to_item(1049, gpui_kit::ScrollStrategy::Bottom);
            cx.notify();
        });
    });
    render(cx, window);
    let last_id = *ids.last().expect("last id");
    cx.update_window(window, |_, window, _| {
        assert!(window.find(format!("track-row-{last_id}")).visible());
        assert!(window.find(format!("cue-badge-{last_id}")).visible());
        assert!(window.find(format!("readonly-badge-{last_id}")).visible());
    })
    .unwrap();
    assert_eq!(
        cx.read(|cx| view.read(cx).resolved_width_recomputes_for_test()),
        baseline
    );

    // Changing RTL direction invalidates and recomputes once.
    cx.update(|cx| state.update(cx, |state, cx| state.set_locale(Locale::Ar, cx)));
    render(cx, window);
    let after_rtl = cx.read(|cx| view.read(cx).resolved_width_recomputes_for_test());
    assert_eq!(after_rtl, baseline + 1);
    render(cx, window);
    assert_eq!(
        cx.read(|cx| view.read(cx).resolved_width_recomputes_for_test()),
        after_rtl
    );

    // Changing viewport width invalidates and recomputes once.
    cx.simulate_window_resize(window, size(px(900.), px(640.)));
    render(cx, window);
    let after_resize = cx.read(|cx| view.read(cx).resolved_width_recomputes_for_test());
    assert_eq!(after_resize, after_rtl + 1);

    // Changing stored column width invalidates and recomputes once.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_column_width(ColumnId::Title, 310, cx);
        });
    });
    render(cx, window);
    assert_eq!(
        cx.read(|cx| view.read(cx).resolved_width_recomputes_for_test()),
        after_resize + 1
    );
}

#[gpui_kit::test]
fn column_resize_drag_is_local_until_mouse_up(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (window, view, state, _) = boot(cx, 1100.0, 640.0);
    cx.update(|cx| view.update(cx, |view, cx| view.set_auto_size(false, cx)));
    seed(&state, cx, 5);
    render(cx, window);

    let state_notifies = Arc::new(AtomicUsize::new(0));
    let _sub = cx.update(|cx| {
        let counter = state_notifies.clone();
        cx.observe(&state, move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
        })
    });

    // Manual width drag: 10 incremental pointer moves must stay local inside TrackTableView.
    let initial_widths = cx.read(|cx| state.read(cx).column_widths().clone());
    let recomputes_before = cx.read(|cx| view.read(cx).resolved_width_recomputes_for_test());
    let handle = cx
        .update_window(window, |_, window, cx| {
            let handle = window.find("col-resize-title").bounds().center();
            window.pointer_down(handle, MouseButton::Left, cx);
            handle
        })
        .unwrap();

    state_notifies.store(0, Ordering::SeqCst);
    for step in 1..=10 {
        let pos = point(handle.x + px((step * 5) as f32), handle.y);
        cx.update_window(window, |_, window, cx| {
            window.pointer_move(pos, Some(MouseButton::Left), cx);
            window.render_frame(cx);
        })
        .unwrap();
    }
    assert_eq!(
        state_notifies.load(Ordering::SeqCst),
        0,
        "MouseMove column resize must not notify WorkbenchState"
    );
    assert!(
        cx.read(|cx| state.read(cx).column_widths() == &initial_widths),
        "MouseMove must not mutate WorkbenchState column_widths"
    );
    assert_eq!(
        cx.read(|cx| view.read(cx).resolved_width_recomputes_for_test()),
        recomputes_before,
        "manual local column drag must not trigger resolved_widths recomputation"
    );
    let preview_width = cx.read(|cx| {
        view.read(cx)
            .header_widths_for_test()
            .iter()
            .find(|(col, _)| *col == ColumnId::Title)
            .map(|(_, w)| *w)
            .unwrap()
    });
    assert!(
        preview_width > 240.0,
        "preview width updated locally: {preview_width}"
    );

    // MouseUp commits the final width to WorkbenchState once.
    cx.update_window(window, |_, window, cx| {
        window.pointer_up(point(handle.x + px(50.0), handle.y), MouseButton::Left, cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(state_notifies.load(Ordering::SeqCst) >= 1);
    assert_eq!(
        cx.read(|cx| state.read(cx).column_widths().get("title").copied()),
        Some(preview_width.round() as i64)
    );

    // Auto-size drag must also keep MouseMove local without WorkbenchState writes until MouseUp.
    cx.update(|cx| view.update(cx, |table, cx| table.set_auto_size(true, cx)));
    render(cx, window);
    let weights_before = cx.read(|cx| state.read(cx).column_weights().clone());
    let artist_handle = cx
        .update_window(window, |_, window, cx| {
            let pos = window.find("col-resize-artist").bounds().center();
            window.pointer_down(pos, MouseButton::Left, cx);
            pos
        })
        .unwrap();
    state_notifies.store(0, Ordering::SeqCst);
    for step in 1..=6 {
        let pos = point(artist_handle.x + px((step * 15) as f32), artist_handle.y);
        cx.update_window(window, |_, window, cx| {
            window.pointer_move(pos, Some(MouseButton::Left), cx);
            window.render_frame(cx);
        })
        .unwrap();
    }
    assert_eq!(state_notifies.load(Ordering::SeqCst), 0);
    assert!(cx.read(|cx| state.read(cx).column_weights() == &weights_before));
    cx.update_window(window, |_, window, cx| {
        window.pointer_up(
            point(artist_handle.x + px(90.0), artist_handle.y),
            MouseButton::Left,
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();
    assert!(state_notifies.load(Ordering::SeqCst) >= 1);
    assert!(
        cx.read(|cx| state.read(cx).column_weights().contains_key("artist")),
        "MouseUp commits auto-size weight to WorkbenchState"
    );
}

#[gpui_kit::test]
fn pointer_click_hides_track_focus_ring_and_submenu_aligns_with_parent_row(
    cx: &mut TestAppContext,
) {
    let (window, view, state, _) = boot(cx, 1280., 820.);
    let ids = seed(&state, cx, 3);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Dest".into()), None, cx)
                .unwrap()
                .id;
            state.select_worklist(home, cx);
            let _ = other;
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        window.hover(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        let bounds = window.find(format!("track-row-{}", ids[0])).bounds().scale(window.scale_factor());
        let theme = state.read(cx).mono_theme();
        assert!(window.painted_quads().iter().any(|quad| quad.bounds == bounds && quad.background.as_solid() == Some(theme.bg_sel)), "hover must preserve the selected row tint");
        window.click_with_modifiers(
            format!("track-row-{}", ids[0]),
            gpui_kit::Modifiers {
                platform: true,
                ..Default::default()
            },
            cx,
        );
        window.render_frame(cx);
        assert!(
            window.try_find(format!("track-focus-{}", ids[0])).is_none(),
            "pointer click + cmd-deselect must not flash sticky track-focus ring"
        );

        view.update(cx, |view, cx| view.focus.focus(window, cx));
        window.press("cmd-down", cx);
        window.render_frame(cx);
        assert!(
            window.try_find(format!("track-focus-{}", ids[1])).is_some(),
            "keyboard navigation must display track-focus ring"
        );

        window.right_click(format!("cell-title-{}", ids[0]), cx);
        window.hover("ctx-add-to-worklist", cx);
        let main = window.find("track-context-menu").bounds();
        let parent_row = window.find("ctx-add-to-worklist").bounds();
        let submenu = window.find("ctx-add-worklist-submenu").bounds();
        assert!(
            submenu.top() > main.top() + px(100.),
            "submenu must align beside parent row rather than pinning at main.top(): main={main:?} parent={parent_row:?} submenu={submenu:?}"
        );
        assert!(
            (submenu.top() - parent_row.top()).abs() <= px(16.),
            "submenu top should stay near parent row top: parent={parent_row:?} submenu={submenu:?}"
        );
    })
    .unwrap();

    for height in [820., 420.] {
        cx.simulate_window_resize(window, size(px(1280.), px(height)));
        for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
            cx.update_window(window, |_, window, cx| {
                view.update(cx, |view, cx| view.close_menus(cx));
                state.update(cx, |state, cx| state.set_locale(locale, cx));
                window.render_frame(cx);
                window.right_click(format!("cell-title-{}", ids[0]), cx);
                let menu = window.find("track-context-menu").bounds();
                let move_row = window.find("ctx-move-to-worklist").bounds();
                let scroll = move_row.bottom() + px(8.) - menu.bottom();
                if scroll > px(0.) {
                    window.scroll(
                        "track-context-menu",
                        ScrollDelta::Pixels(point(px(0.), -scroll)),
                        cx,
                    );
                }
                for (trigger, submenu_id) in [
                    ("ctx-add-to-worklist", "ctx-add-worklist-submenu"),
                    ("ctx-move-to-worklist", "ctx-move-worklist-submenu"),
                ] {
                    window.hover(trigger, cx);
                    let parent = window.find(trigger).bounds();
                    let submenu = window.find(submenu_id).bounds();
                    let expected_top = parent.top().min(px(height - 8.) - submenu.size.height);
                    assert!(
                        (submenu.top() - expected_top).abs() <= px(1.),
                        "submenu follows the measured row with viewport clamping: locale={locale:?} parent={parent:?} submenu={submenu:?}"
                    );
                    assert!(submenu.top() >= px(8.));
                    assert!(submenu.bottom() <= px(height - 8.));
                }
                if height < 600. {
                    let before = window.find("ctx-move-to-worklist").bounds();
                    window.scroll(
                        "track-context-menu",
                        ScrollDelta::Pixels(point(px(0.), px(-40.))),
                        cx,
                    );
                    let parent = window.find("ctx-move-to-worklist").bounds();
                    let submenu = window.find("ctx-move-worklist-submenu").bounds();
                    assert!(parent.top() < before.top(), "the main menu must scroll");
                    assert!((submenu.top() - parent.top()).abs() <= px(1.));
                }
                window.click("ctx-move-to-worklist", cx);
                assert!(view.read(cx).submenu_focus.is_focused(window));
                let (back, forward) = if locale == Locale::Ar {
                    ("right", "left")
                } else {
                    ("left", "right")
                };
                window.press(back, cx);
                assert!(view.read(cx).submenu.is_none());
                assert!(view.read(cx).row_menu.is_some());
                assert!(view.read(cx).menu_focus.is_focused(window));
                window.press(forward, cx);
                assert_eq!(view.read(cx).submenu, Some(super::MenuSubmenu::Move));
                window.press("escape", cx);
                assert!(view.read(cx).submenu.is_none());
                assert!(view.read(cx).row_menu.is_some());
                window.hover("ctx-add-to-worklist", cx);
                window.click_at("track-table-canvas", point(px(20.), px(20.)), cx);
                assert!(view.read(cx).row_menu.is_none());
                assert!(view.read(cx).submenu.is_none());
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn row_menu_submenu_counts_memberships_once_per_open(cx: &mut TestAppContext) {
    let (window, view, state, _) = boot(cx, 950., 700.);
    let ids = seed(&state, cx, 3);
    let other = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Other".into()), None, cx)
                .unwrap()
                .id;
            state.add_tracks_to_worklist_now(other, vec![ids[0]], cx);
            state.select_worklist(home, cx);
            other
        })
    });
    let queries =
        |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).membership_queries_for_test);
    render(cx, window);
    let open_submenu = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.click(format!("cell-title-{}", ids[0]), cx);
            window.click_with_modifiers(format!("cell-title-{}", ids[2]), Modifiers::shift(), cx);
            window.right_click(format!("cell-title-{}", ids[1]), cx);
            window.hover("ctx-add-to-worklist", cx);
        })
        .unwrap();
        for _ in 0..4 {
            cx.run_until_parked();
            render(cx, window);
        }
    };
    open_submenu(cx);
    assert_eq!(
        queries(cx),
        1,
        "one query for the three selected tracks, not one per render"
    );
    cx.update_window(window, |_, window, _| {
        assert_eq!(
            window.find(format!("ctx-add-worklist-{other}")).label(),
            Some("Other (1/3)")
        );
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| window.press("escape", cx))
        .unwrap();
    open_submenu(cx);
    assert_eq!(queries(cx), 2, "reopening asks again");
}
