use super::*;
use crate::{LayoutPresetId, WorkspaceState};
use serde_json::json;
use std::collections::BTreeMap;

fn spec_min_size(plugin: &str, (col_span, row_span): (u16, u16)) -> (i32, i32) {
    match plugin {
        "library" => (360, 220),
        "player" => {
            if row_span <= 6 || col_span >= row_span.saturating_mul(2) {
                (320, 56)
            } else {
                (200, 240)
            }
        }
        "transcode.queue" => (220, 140),
        "lyrics.live" => (200, 160),
        "cover-viewer.live" => (160, 160),
        "spectrogram.live" => (220, 140),
        "peak-meter" => (120, 96),
        "spectrum" => (180, 96),
        "oscilloscope" => (160, 96),
        "chat" => (220, 220),
        _ => (180, 148),
    }
}

fn tab(id: &str, plugin: &str, run_id: &str) -> TabRecord {
    TabRecord {
        id: id.to_owned(),
        plugin: plugin.to_owned(),
        run_id: run_id.to_owned(),
        title: None,
        state: json!({}),
    }
}

fn block(id: &str, tab_id: &str, col: u16, row: u16, col_span: u16, row_span: u16) -> CanvasItem {
    CanvasItem::Block {
        id: id.to_owned(),
        tab_id: tab_id.to_owned(),
        rect: GridRect::new(col, row, col_span, row_span),
    }
}

fn tabs_map(entries: Vec<TabRecord>) -> BTreeMap<String, TabRecord> {
    entries.into_iter().map(|t| (t.id.clone(), t)).collect()
}

/// Player comfort ceilings mirroring `PlayerEntry::preferred_max_height_for_span`; every
/// other plugin is elastic.
fn classic_bounds(plugin: &str, (col_span, row_span): (u16, u16)) -> ItemSizeBounds {
    let (min_w, min_h) = spec_min_size(plugin, (col_span, row_span));
    let preferred_max_h = match plugin {
        "player" if col_span >= row_span.saturating_mul(2) => match row_span {
            0..=3 => Some(68),
            4 => Some(96),
            5 => Some(128),
            6 => Some(160),
            7 => Some(196),
            _ => None,
        },
        _ => None,
    };
    ItemSizeBounds {
        min_w,
        min_h,
        preferred_max_h,
    }
}

/// `ClassicWorkbench` with the player bar grown to `player_rows` rows and the library /
/// lyrics band squeezed into the remaining rows.
fn classic_with_player_rows(player_rows: u16) -> WorkspaceState {
    let mut workspace = WorkspaceState::from_preset(LayoutPresetId::ClassicWorkbench);
    let top_rows = GRID_ROWS - player_rows;
    workspace.items[0] = block(
        "preset-classic-library",
        "tab-library-main",
        0,
        0,
        32,
        top_rows,
    );
    if let CanvasItem::Group { rect, .. } = &mut workspace.items[1] {
        *rect = GridRect::new(32, 0, 16, top_rows);
    }
    workspace.items[2] = block(
        "preset-classic-player",
        "tab-player-live",
        0,
        top_rows,
        48,
        player_rows,
    );
    workspace
}

fn assert_no_overlaps(items: &[CanvasItem]) {
    for (i, a) in items.iter().enumerate() {
        for b in items.iter().skip(i + 1) {
            assert!(
                !a.rect().overlaps(b.rect()),
                "items {} ({:?}) and {} ({:?}) overlap",
                a.id(),
                a.rect(),
                b.id(),
                b.rect()
            );
        }
    }
}

#[test]
fn all_three_builtin_presets_validate_and_fit_within_tight_dag_stage_bounds() {
    for preset in [
        LayoutPresetId::ClassicWorkbench,
        LayoutPresetId::PureListening,
        LayoutPresetId::AcousticMastering,
        LayoutPresetId::Blank,
    ] {
        let ws = WorkspaceState::from_preset(preset);
        assert!(ws.validate().is_ok(), "{preset:?} failed validate");
        let min_stage = compute_min_stage_pixels(
            &ws.items,
            &ws.tabs,
            CanvasResizeMode::FollowNoOverflow,
            spec_min_size,
        );
        assert!(
            min_stage.width <= 596,
            "{preset:?} min_stage.width = {}",
            min_stage.width
        );
        assert!(
            min_stage.height <= 392,
            "{preset:?} min_stage.height = {}",
            min_stage.height
        );
    }

    let classic = WorkspaceState::from_preset(LayoutPresetId::ClassicWorkbench);
    assert_eq!(WorkspaceState::default(), classic);
    assert_eq!(
        compute_min_stage_pixels(
            &classic.items,
            &classic.tabs,
            CanvasResizeMode::FollowNoOverflow,
            spec_min_size,
        ),
        CanvasSizePx {
            width: 596,
            height: 326,
        }
    );

    let pure = WorkspaceState::from_preset(LayoutPresetId::PureListening);
    assert_eq!(
        compute_min_stage_pixels(
            &pure.items,
            &pure.tabs,
            CanvasResizeMode::FollowNoOverflow,
            spec_min_size,
        ),
        CanvasSizePx {
            width: 464,
            height: 352,
        }
    );

    let master = WorkspaceState::from_preset(LayoutPresetId::AcousticMastering);
    assert_eq!(
        compute_min_stage_pixels(
            &master.items,
            &master.tabs,
            CanvasResizeMode::FollowNoOverflow,
            spec_min_size,
        ),
        CanvasSizePx {
            width: 596,
            height: 392,
        }
    );

    let blank = WorkspaceState::from_preset(LayoutPresetId::Blank);
    assert!(blank.items.is_empty());
    assert!(blank.tabs.is_empty());
    assert_eq!(
        compute_min_stage_pixels(
            &blank.items,
            &blank.tabs,
            CanvasResizeMode::FollowNoOverflow,
            spec_min_size,
        ),
        CanvasSizePx {
            width: 360,
            height: 220,
        }
    );
    assert_eq!(
        compute_min_stage_pixels(
            &classic.items,
            &classic.tabs,
            CanvasResizeMode::FixedScroll,
            spec_min_size,
        ),
        CanvasSizePx {
            width: 360,
            height: 220,
        }
    );
}

#[test]
fn solve_stage_tracks_matches_uniform_when_spacious_and_protects_floors_when_tight() {
    let classic = WorkspaceState::from_preset(LayoutPresetId::ClassicWorkbench);

    // Spacious desktop stage: strictly uniform (matches rect_pixel_bounds to < 0.01 px).
    let wide = CanvasSizePx {
        width: 1280,
        height: 780,
    };
    let wide_tracks = solve_stage_tracks(
        &classic.items,
        &classic.tabs,
        CanvasResizeMode::FollowNoOverflow,
        wide,
        spec_min_size,
    );
    for item in &classic.items {
        let (tx, ty, tw, th) = wide_tracks.rect_pixel_bounds(item.rect());
        let (ux, uy, uw, uh) = rect_pixel_bounds(item.rect(), wide);
        assert!((tx - ux).abs() < 0.01 && (ty - uy).abs() < 0.01);
        assert!((tw - uw).abs() < 0.01 && (th - uh).abs() < 0.01);
    }

    // Compact height (400px stage): player holds firm at 56px while library & right absorb shrinkage.
    let compact = CanvasSizePx {
        width: 1280,
        height: 400,
    };
    let compact_tracks = solve_stage_tracks(
        &classic.items,
        &classic.tabs,
        CanvasResizeMode::FollowNoOverflow,
        compact,
        spec_min_size,
    );
    let (_, lib_y, _, lib_h) = compact_tracks.rect_pixel_bounds(classic.items[0].rect());
    let (_, player_y, _, player_h) = compact_tracks.rect_pixel_bounds(classic.items[2].rect());
    assert!((lib_y - 6.0).abs() < 0.05);
    assert!((lib_h - 328.0).abs() < 0.05, "lib_h={lib_h}");
    assert!((player_y - (lib_y + lib_h + 4.0)).abs() < 0.05);
    assert!((player_h - 56.0).abs() < 0.05, "player_h={player_h}");
    assert!((player_y + player_h + 6.0 - 400.0).abs() < 0.05);

    // Exact minimum stage (596x326): every block meets its exact minimum pixel size with zero overflow.
    let tight = CanvasSizePx {
        width: 596,
        height: 326,
    };
    let tight_tracks = solve_stage_tracks(
        &classic.items,
        &classic.tabs,
        CanvasResizeMode::FollowNoOverflow,
        tight,
        spec_min_size,
    );
    let (lx, ly, lw, lh) = tight_tracks.rect_pixel_bounds(classic.items[0].rect());
    let (rx, ry, rw, rh) = tight_tracks.rect_pixel_bounds(classic.items[1].rect());
    let (px_x, py, pw, ph) = tight_tracks.rect_pixel_bounds(classic.items[2].rect());
    assert!((lx - 6.0).abs() < 0.05 && (lw - 360.0).abs() < 0.05);
    assert!((rx - (lx + lw + 4.0)).abs() < 0.05 && (rw - 220.0).abs() < 0.05);
    assert!((ly - 6.0).abs() < 0.05 && (lh - 254.0).abs() < 0.05);
    assert!((ry - 6.0).abs() < 0.05 && (rh - 254.0).abs() < 0.05);
    assert!((px_x - 6.0).abs() < 0.05 && (pw - 584.0).abs() < 0.05);
    assert!((py - (ly + lh + 4.0)).abs() < 0.05 && (ph - 56.0).abs() < 0.05);
    assert!((rx + rw + 6.0 - 596.0).abs() < 0.05);
    assert!((py + ph + 6.0 - 326.0).abs() < 0.05);

    // Extreme thin 2-row player strip must NOT inflate min_stage_h to 968px.
    let thin_items = vec![
        block("lib", "tab-library-main", 0, 0, 48, 30),
        block("player", "tab-player-live", 0, 30, 48, 2),
    ];
    let thin_min = compute_min_stage_pixels(
        &thin_items,
        &classic.tabs,
        CanvasResizeMode::FollowNoOverflow,
        spec_min_size,
    );
    assert_eq!(
        thin_min.height, 308,
        "30*4 cells + 29*4 gaps (236) + 4 + 56 + 12 = 308"
    );
    let thin_tracks = solve_stage_tracks(
        &thin_items,
        &classic.tabs,
        CanvasResizeMode::FollowNoOverflow,
        thin_min,
        spec_min_size,
    );
    let (_, _, _, thin_lib_h) = thin_tracks.rect_pixel_bounds(thin_items[0].rect());
    let (_, _, _, thin_player_h) = thin_tracks.rect_pixel_bounds(thin_items[1].rect());
    assert!(thin_lib_h >= 219.9 && thin_player_h >= 55.9);
}

#[test]
fn solve_grid_dodge_supports_rest_elastic_return_cascade_wall_swap_and_saturation() {
    let tabs = tabs_map(vec![
        tab("t-a", "peak-meter", "live"),
        tab("t-b", "spectrum", "live"),
        tab("t-c", "oscilloscope", "live"),
    ]);
    let rest = vec![
        block("a", "t-a", 0, 0, 12, 8),
        block("b", "t-b", 12, 0, 12, 8),
        block("c", "t-c", 24, 0, 12, 8),
    ];
    let stage = CanvasSizePx {
        width: 1280,
        height: 720,
    };

    // Moving A onto B pushes B out of the way cleanly; moving past B snaps B back to rest_rect.
    let pushed = solve_grid_dodge(
        &rest,
        &tabs,
        "a",
        GridRect::new(8, 0, 12, 8),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("dodge succeeds");
    assert_no_overlaps(&pushed);
    assert_eq!(pushed[0].rect(), GridRect::new(8, 0, 12, 8));
    assert_ne!(pushed[1].rect(), rest[1].rect());

    // Dragging A completely past B (into free row 12..20) restores B and C to exact rest_rect.
    let elastic = solve_grid_dodge(
        &rest,
        &tabs,
        "a",
        GridRect::new(0, 12, 12, 8),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("elastic return succeeds");
    assert_eq!(elastic[1].rect(), rest[1].rect());
    assert_eq!(elastic[2].rect(), rest[2].rect());

    // Wall-swap: A at (0..12, 24..32) dragged into B at (36..48, 24..32) while rest of grid is blocked
    // forces B to swap cleanly into rest[A] = (0..12, 24..32).
    let wall_tabs = tabs_map(vec![
        tab("t-a", "peak-meter", "live"),
        tab("t-b", "spectrum", "live"),
        tab("t-top", "library", "main"),
        tab("t-mid", "lyrics.live", "live"),
    ]);
    let wall_rest = vec![
        block("a", "t-a", 0, 24, 12, 8),
        block("b", "t-b", 36, 24, 12, 8),
        block("top", "t-top", 0, 0, 48, 24),
        block("mid", "t-mid", 12, 24, 24, 8),
    ];
    let swapped = solve_grid_dodge(
        &wall_rest,
        &wall_tabs,
        "a",
        GridRect::new(36, 24, 12, 8),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("wall swap succeeds");
    assert_no_overlaps(&swapped);
    assert_eq!(swapped[0].rect(), GridRect::new(36, 24, 12, 8));
    assert_eq!(swapped[1].rect(), GridRect::new(0, 24, 12, 8));

    // Multi-item B -> C cascade: floor occupies row 8..32 so B must push right into C, cascading C right.
    let cascade_tabs = tabs_map(vec![
        tab("t-a", "peak-meter", "live"),
        tab("t-b", "spectrum", "live"),
        tab("t-c", "oscilloscope", "live"),
        tab("t-floor", "library", "main"),
    ]);
    let cascade_rest = vec![
        block("a", "t-a", 0, 0, 12, 8),
        block("b", "t-b", 12, 0, 12, 8),
        block("c", "t-c", 24, 0, 12, 8),
        block("floor", "t-floor", 0, 8, 48, 24),
    ];
    let cascaded = solve_grid_dodge(
        &cascade_rest,
        &cascade_tabs,
        "a",
        GridRect::new(8, 0, 12, 8),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("B -> C cascade succeeds");
    assert_no_overlaps(&cascaded);
    assert_eq!(cascaded[0].rect(), GridRect::new(8, 0, 12, 8));
    assert_eq!(cascaded[1].rect(), GridRect::new(20, 0, 12, 8));
    assert_eq!(cascaded[2].rect(), GridRect::new(32, 0, 12, 8));
    assert_eq!(cascaded[3].rect(), GridRect::new(0, 8, 48, 24));

    // Saturated grid where no valid placement exists returns None.
    assert!(
        solve_grid_dodge(
            &wall_rest,
            &wall_tabs,
            "a",
            GridRect::new(32, 24, 12, 8),
            CanvasResizeMode::FollowNoOverflow,
            stage,
            spec_min_size,
        )
        .is_none()
    );
}

#[test]
fn solve_grid_resize_translates_then_compresses_neighbors_and_enforces_min_sizes() {
    let tabs = tabs_map(vec![
        tab("t-a", "library", "main"),
        tab("t-b", "chat", "new"),
    ]);
    let rest = vec![
        block("a", "t-a", 0, 0, 24, 32),
        block("b", "t-b", 24, 0, 20, 32),
    ];
    let stage = CanvasSizePx {
        width: 1280,
        height: 720,
    };

    // Expanding A East by +4 first translates B right to 28..48 without shrinking B.
    let translated = solve_grid_resize(
        &rest,
        &tabs,
        "a",
        ResizeDir::E,
        (4, 0),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("translate outward");
    assert_eq!(translated[0].rect(), GridRect::new(0, 0, 28, 32));
    assert_eq!(translated[1].rect(), GridRect::new(28, 0, 20, 32));

    // Expanding A East by +8 pushes B to wall 48 and compresses B from col_span=20 to 16.
    let compressed = solve_grid_resize(
        &rest,
        &tabs,
        "a",
        ResizeDir::E,
        (8, 0),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("compress after hitting wall");
    assert_eq!(compressed[0].rect(), GridRect::new(0, 0, 32, 32));
    assert_eq!(compressed[1].rect(), GridRect::new(32, 0, 16, 32));
    assert_no_overlaps(&compressed);

    // Expanding A East by +20 would force B below its 220px min_w (9 cols at 1280px), so hard-stop returns None.
    assert!(
        solve_grid_resize(
            &rest,
            &tabs,
            "a",
            ResizeDir::E,
            (20, 0),
            CanvasResizeMode::FollowNoOverflow,
            stage,
            spec_min_size,
        )
        .is_none()
    );

    // Shrinking A clamps cleanly at A's exact minimum span at 1280px (14 cols = 367px >= 360px).
    let shrunk = solve_grid_resize(
        &rest,
        &tabs,
        "a",
        ResizeDir::E,
        (-20, 0),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("clamped shrink succeeds");
    assert_eq!(shrunk[0].rect().col_span, 14);
    let (_, _, shrunk_w, _) = rect_pixel_bounds(shrunk[0].rect(), stage);
    assert!(shrunk_w >= 360.0);

    // Corner resize (Se) pushes/compresses both horizontal and vertical neighbors.
    let corner_tabs = tabs_map(vec![
        tab("t-a", "peak-meter", "live"),
        tab("t-e", "spectrum", "live"),
        tab("t-s", "oscilloscope", "live"),
    ]);
    let corner_rest = vec![
        block("a", "t-a", 0, 0, 24, 16),
        block("east", "t-e", 24, 0, 24, 16),
        block("south", "t-s", 0, 16, 48, 16),
    ];
    let corner_resized = solve_grid_resize(
        &corner_rest,
        &corner_tabs,
        "a",
        ResizeDir::Se,
        (8, 4),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("corner resize compresses east and south neighbors");
    assert_no_overlaps(&corner_resized);
    assert_eq!(corner_resized[0].rect(), GridRect::new(0, 0, 32, 20));
    assert_eq!(corner_resized[1].rect(), GridRect::new(32, 0, 16, 16));
    assert_eq!(corner_resized[2].rect(), GridRect::new(0, 20, 48, 12));

    // Adaptive `player`: horizontal bar (18x6) cannot shrink col_span below 320px min width (13 cols at 1280px).
    let player_tabs = tabs_map(vec![tab("t-p", "player", "live")]);
    let player_bar = vec![block("player", "t-p", 0, 0, 18, 6)];
    let player_shrunk = solve_grid_resize(
        &player_bar,
        &player_tabs,
        "player",
        ResizeDir::E,
        (-10, 0),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("adaptive player stops at bar min width");
    assert_eq!(player_shrunk[0].rect().col_span, 13);
}

#[test]
fn hit_test_merge_target_matches_inner_50_percent_core_only() {
    let items = vec![
        block("a", "t-a", 0, 0, 16, 16),
        block("b", "t-b", 16, 0, 16, 16),
    ];
    let stage = CanvasSizePx {
        width: 1280,
        height: 720,
    };
    let (bx, by, bw, bh) = rect_pixel_bounds(items[1].rect(), stage);

    // Center of B hits B.
    assert_eq!(
        hit_test_merge_target(&items, "a", (bx + bw * 0.5, by + bh * 0.5), stage),
        Some("b".to_owned())
    );
    // Outer 25% border of B does not hit.
    assert_eq!(
        hit_test_merge_target(&items, "a", (bx + bw * 0.1, by + bh * 0.5), stage),
        None
    );
    // Pointer inside active_id A never returns A.
    let (ax, ay, aw, ah) = rect_pixel_bounds(items[0].rect(), stage);
    assert_eq!(
        hit_test_merge_target(&items, "a", (ax + aw * 0.5, ay + ah * 0.5), stage),
        None
    );
}

#[test]
fn group_merge_expands_span_for_group_header_and_single_survivor_unwraps_to_block() {
    // Review Focus #2: merging 220x220 `chat` onto 12x8 `peak-meter` expands height for 254px Group min_h,
    // and extracting `chat` unwraps the remaining 1-tab Group back into `CanvasItem::Block`.
    // Also assert merging returns `None` when live_stage_px is smaller than resulting min_stage_pixels.
    let tabs = tabs_map(vec![
        tab("t-peak", "peak-meter", "live"),
        tab("t-chat", "chat", "new"),
        tab("t-neighbor", "spectrum", "live"),
    ]);
    let items = vec![
        block("peak", "t-peak", 0, 0, 12, 8),
        block("chat", "t-chat", 16, 0, 16, 28),
        block("neighbor", "t-neighbor", 0, 8, 12, 8),
    ];
    let stage = CanvasSizePx {
        width: 960,
        height: 640,
    };

    let merged = merge_into_item(
        &items,
        &tabs,
        &["t-chat".to_owned()],
        "peak",
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("merge into peak-meter succeeds by expanding and dodging neighbor");
    assert_no_overlaps(&merged);
    assert_eq!(merged.len(), 2);

    let group = merged
        .iter()
        .find(|item| item.id() == "peak")
        .expect("target item kept");
    match group {
        CanvasItem::Group {
            tab_ids,
            active_tab_id,
            rect,
            ..
        } => {
            assert_eq!(tab_ids, &["t-peak", "t-chat"]);
            assert_eq!(active_tab_id, "t-chat");
            assert!(
                rect.row_span > 8,
                "expected row_span expansion for 254px Group min_h, got {:?}",
                rect
            );
        }
        other => panic!("expected Group after merge, got {other:?}"),
    }

    // Small live_stage_px cannot fit 254px Group min_h + neighbor cleanly -> returns None.
    assert!(
        merge_into_item(
            &items,
            &tabs,
            &["t-chat".to_owned()],
            "peak",
            CanvasResizeMode::FollowNoOverflow,
            CanvasSizePx {
                width: 360,
                height: 240,
            },
            spec_min_size,
        )
        .is_none()
    );

    // Extracting `t-chat` unwraps the remaining 1-tab Group back into `CanvasItem::Block`.
    let extracted = extract_from_group(
        &merged,
        &tabs,
        "peak",
        "t-chat",
        "chat-extracted".to_owned(),
        (16, 28),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("extracting chat succeeds and unwraps survivor");
    assert_no_overlaps(&extracted);
    assert_eq!(extracted.len(), 3);
    let survivor = extracted
        .iter()
        .find(|item| item.id() == "peak")
        .expect("survivor remains");
    assert!(
        matches!(survivor, CanvasItem::Block { tab_id, .. } if tab_id == "t-peak"),
        "expected unwrapped Block, got {survivor:?}"
    );
    let placed_chat = extracted
        .iter()
        .find(|item| item.id() == "chat-extracted")
        .expect("extracted block placed");
    assert!(matches!(placed_chat, CanvasItem::Block { tab_id, .. } if tab_id == "t-chat"));
}

#[test]
fn compact_to_follow_grid_pulls_offscreen_scroll_blocks_into_48x32_without_overlap() {
    // Review Focus #3: block at col=60..80, row=36..48 in FixedScroll compacts inside 0..48 x 0..32.
    let tabs = tabs_map(vec![
        tab("t-a", "library", "main"),
        tab("t-b", "spectrum", "live"),
    ]);
    let items = vec![
        block("a", "t-a", 0, 0, 32, 24),
        block("b", "t-b", 60, 36, 20, 12),
    ];
    let stage = CanvasSizePx {
        width: 1280,
        height: 720,
    };

    let compacted = compact_to_follow_grid(&items, &tabs, stage, spec_min_size)
        .expect("compaction into 48x32 succeeds");
    assert_no_overlaps(&compacted);
    assert_eq!(compacted.len(), 2);
    for item in &compacted {
        assert!(
            item.rect().fits_in(GRID_COLS, GRID_ROWS),
            "{} out of 48x32 bounds: {:?}",
            item.id(),
            item.rect()
        );
    }
}

#[test]
fn compact_to_follow_grid_handles_boundary_round_overlap_and_preserves_groups() {
    let stage = CanvasSizePx {
        width: 1280,
        height: 720,
    };

    // Boundary rounding overlap: 46*48/56 rounds up to 40 for library while floor floors to 39 for chat.
    let block_tabs = tabs_map(vec![
        tab("t-lib", "library", "main"),
        tab("t-chat", "chat", "new"),
    ]);
    let boundary_blocks = vec![
        block("lib", "t-lib", 0, 0, 46, 32),
        block("chat", "t-chat", 46, 0, 10, 32),
    ];
    let compacted_blocks =
        compact_to_follow_grid(&boundary_blocks, &block_tabs, stage, spec_min_size)
            .expect("boundary overlap resolves via slack carving");
    assert_no_overlaps(&compacted_blocks);
    assert_eq!(compacted_blocks.len(), 2);
    for item in &compacted_blocks {
        assert!(item.rect().fits_in(GRID_COLS, GRID_ROWS));
    }

    // Group item surviving compaction across the same boundary overlap keeps its Group identity & tabs.
    let group_tabs = tabs_map(vec![
        tab("t-lib", "library", "main"),
        tab("t-chat", "chat", "new"),
        tab("t-lyrics", "lyrics.live", "live"),
    ]);
    let boundary_with_group = vec![
        block("lib", "t-lib", 0, 0, 46, 32),
        CanvasItem::Group {
            id: "grp".to_owned(),
            tab_ids: vec!["t-chat".to_owned(), "t-lyrics".to_owned()],
            active_tab_id: "t-chat".to_owned(),
            rect: GridRect::new(46, 0, 10, 32),
        },
    ];
    let compacted_group =
        compact_to_follow_grid(&boundary_with_group, &group_tabs, stage, spec_min_size)
            .expect("group survives compaction via slack carving");
    assert_no_overlaps(&compacted_group);
    assert_eq!(compacted_group.len(), 2);
    assert!(matches!(
        &compacted_group[1],
        CanvasItem::Group { id, tab_ids, active_tab_id, rect }
            if id == "grp"
                && tab_ids == &["t-chat", "t-lyrics"]
                && active_tab_id == "t-chat"
                && rect.fits_in(GRID_COLS, GRID_ROWS)
    ));
}

#[test]
fn compact_to_follow_grid_adapts_player_aspect_ratio_into_fourteen_free_columns() {
    let stage = CanvasSizePx {
        width: 1280,
        height: 720,
    };
    let tabs = tabs_map(vec![
        tab("t-lib", "library", "main"),
        tab("t-spec", "spectrum", "live"),
        tab("t-player", "player", "live"),
    ]);
    // At max_right=64 (scale_x=0.75): library -> 0..34 x 0..32, spectrum -> 34..48 x 0..24,
    // leaving 34..48 x 24..32 (14x8) free. player scales to (15, 8) bar and must skip (14, 8) card
    // (min_r=11) to place as (14, 7) bar at (34, 24, 14, 7).
    let items = vec![
        block("lib", "t-lib", 0, 0, 45, 32),
        block("spec", "t-spec", 46, 0, 18, 24),
        block("player", "t-player", 44, 24, 20, 8),
    ];
    let compacted = compact_to_follow_grid(&items, &tabs, stage, spec_min_size)
        .expect("player adapts from (15, 8) to (14, 7) bar inside 14 free columns");
    assert_no_overlaps(&compacted);
    assert_eq!(compacted.len(), 3);
    assert_eq!(compacted[0].rect(), GridRect::new(0, 0, 34, 32));
    assert_eq!(compacted[1].rect(), GridRect::new(34, 0, 14, 24));
    assert_eq!(compacted[2].rect(), GridRect::new(34, 24, 14, 7));
}

#[test]
fn auto_place_block_uses_free_space_or_carves_slack_without_upward_gravity() {
    let mut tabs = tabs_map(vec![tab("t-player", "player", "live")]);
    // Bottom-placed player must stay at row=28..32 when another block is placed.
    let existing = vec![block("player", "t-player", 0, 28, 48, 4)];
    tabs.insert("t-peak".into(), tab("t-peak", "peak-meter", "live"));
    let stage = CanvasSizePx {
        width: 1280,
        height: 720,
    };

    let placed = auto_place_block(
        &existing,
        &tabs,
        "peak".to_owned(),
        "t-peak".to_owned(),
        (12, 8),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("places into empty region");
    assert_no_overlaps(&placed);
    assert_eq!(placed[0].rect(), GridRect::new(0, 28, 48, 4));
    assert!(placed[1].rect().fits_in(GRID_COLS, GRID_ROWS));

    // Full ClassicWorkbench carves space from largest-slack item (`library`) when placing `peak-meter`.
    let mut full_ws = WorkspaceState::from_preset(LayoutPresetId::ClassicWorkbench);
    full_ws
        .tabs
        .insert("t-peak".into(), tab("t-peak", "peak-meter", "live"));
    let carved = auto_place_block(
        &full_ws.items,
        &full_ws.tabs,
        "item-peak".to_owned(),
        "t-peak".to_owned(),
        (12, 8),
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("carves space from library slack");
    assert_no_overlaps(&carved);
    assert_eq!(carved.len(), 4);
    for item in &carved {
        assert!(item.rect().fits_in(GRID_COLS, GRID_ROWS));
    }

    // Saturated stage (48x32 filled with 6 blocks of 16x16 `chat` at 800x600 where each `chat`
    // requires 14x13 and `peak-meter` requires 8x6) leaves only 2 cols / 3 rows of slack per item.
    let tight_stage = CanvasSizePx {
        width: 800,
        height: 600,
    };
    let tight_tabs = tabs_map(vec![
        tab("t-1", "chat", "s1"),
        tab("t-2", "chat", "s2"),
        tab("t-3", "chat", "s3"),
        tab("t-4", "chat", "s4"),
        tab("t-5", "chat", "s5"),
        tab("t-6", "chat", "s6"),
        tab("t-extra", "peak-meter", "live"),
    ]);
    let tight_items = vec![
        block("b1", "t-1", 0, 0, 16, 16),
        block("b2", "t-2", 16, 0, 16, 16),
        block("b3", "t-3", 32, 0, 16, 16),
        block("b4", "t-4", 0, 16, 16, 16),
        block("b5", "t-5", 16, 16, 16, 16),
        block("b6", "t-6", 32, 16, 16, 16),
    ];
    assert!(
        auto_place_block(
            &tight_items,
            &tight_tabs,
            "b-extra".to_owned(),
            "t-extra".to_owned(),
            (12, 8),
            CanvasResizeMode::FollowNoOverflow,
            tight_stage,
            spec_min_size,
        )
        .is_none()
    );
}

#[test]
fn merging_tab_out_of_two_tab_group_unwraps_source_and_adaptive_card_to_bar_checks_width() {
    let tabs = tabs_map(vec![
        tab("t-a", "peak-meter", "live"),
        tab("t-b", "spectrum", "live"),
        tab("t-c", "oscilloscope", "live"),
    ]);
    let items = vec![
        CanvasItem::Group {
            id: "g-src".to_owned(),
            tab_ids: vec!["t-a".to_owned(), "t-b".to_owned()],
            active_tab_id: "t-a".to_owned(),
            rect: GridRect::new(0, 0, 16, 16),
        },
        block("c", "t-c", 16, 0, 16, 16),
    ];
    let stage = CanvasSizePx {
        width: 1280,
        height: 720,
    };

    let merged = merge_into_item(
        &items,
        &tabs,
        &["t-a".to_owned()],
        "c",
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("merge from 2-tab group succeeds");
    assert_no_overlaps(&merged);
    assert!(matches!(
        &merged[0],
        CanvasItem::Block { id, tab_id, .. } if id == "g-src" && tab_id == "t-b"
    ));
    assert!(matches!(
        &merged[1],
        CanvasItem::Group { id, tab_ids, active_tab_id, .. }
            if id == "c" && tab_ids == &["t-c", "t-a"] && active_tab_id == "t-a"
    ));

    // Adaptive `player` vertical card at 10x24 (200x240 fits at 1280x720) cannot shrink vertically
    // to 10x6 (which becomes a horizontal bar needing 320px width = 13 cols > 10 cols).
    let player_tabs = tabs_map(vec![tab("t-p", "player", "live")]);
    let player_card = vec![block("player", "t-p", 0, 0, 10, 24)];
    assert!(
        solve_grid_resize(
            &player_card,
            &player_tabs,
            "player",
            ResizeDir::S,
            (0, -18),
            CanvasResizeMode::FollowNoOverflow,
            stage,
            spec_min_size,
        )
        .is_none()
    );
}

#[test]
fn comfort_cap_caps_full_width_player_band_and_donates_surplus_to_elastic_band() {
    let classic = WorkspaceState::from_preset(LayoutPresetId::ClassicWorkbench);
    let stage = CanvasSizePx {
        width: 1600,
        height: 1040,
    };

    let capped = solve_stage_tracks_bounded(
        &classic.items,
        &classic.tabs,
        CanvasResizeMode::FollowNoOverflow,
        stage,
        classic_bounds,
    );
    let (_, library_y, _, library_h) = capped.rect_pixel_bounds(classic.items[0].rect());
    let (_, right_y, _, right_h) = capped.rect_pixel_bounds(classic.items[1].rect());
    let (_, player_y, _, player_h) = capped.rect_pixel_bounds(classic.items[2].rect());

    assert!(
        (player_h - 68.0).abs() < 0.5,
        "capped default 3-row player height {player_h} must land on its 68px comfort ceiling"
    );
    assert!(player_h <= 68.5);
    // The library and the lyrics/chat group share the elastic band and grow together.
    assert!((right_y - library_y).abs() < 0.05);
    assert!((right_h - library_h).abs() < 0.05);
    assert!((library_y - 6.0).abs() < 0.05, "library_y={library_y}");
    // Surplus keeps the bands gap-free and flush with the stage.
    assert!((player_y - (library_y + library_h + 4.0)).abs() < 0.05);
    assert!((player_y + player_h + 6.0 - 1040.0).abs() < 0.05);

    // Without the comfort ceiling the same band is a uniform 4-row band and the library is shorter.
    let uncapped = solve_stage_tracks(
        &classic.items,
        &classic.tabs,
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    );
    let (_, _, _, uncapped_library_h) = uncapped.rect_pixel_bounds(classic.items[0].rect());
    let (_, _, _, uncapped_player_h) = uncapped.rect_pixel_bounds(classic.items[2].rect());
    assert!(uncapped_player_h > player_h + 15.0);
    assert!(
        library_h > uncapped_library_h + 15.0,
        "elastic band must absorb the player surplus"
    );
}

#[test]
fn comfort_cap_monotonic_across_rows_4_to_8_and_lifts_when_shared_with_uncapped_sibling() {
    let stage = CanvasSizePx {
        width: 1600,
        height: 1040,
    };
    let mut heights = Vec::new();
    for (rows, expected) in [
        (3u16, 68.0f32),
        (4, 96.0),
        (5, 128.0),
        (6, 160.0),
        (7, 196.0),
    ] {
        let workspace = classic_with_player_rows(rows);
        let layout = solve_stage_tracks_bounded(
            &workspace.items,
            &workspace.tabs,
            CanvasResizeMode::FollowNoOverflow,
            stage,
            classic_bounds,
        );
        let (_, _, _, height) = layout.rect_pixel_bounds(workspace.items[2].rect());
        assert!(
            (height - expected).abs() < 0.5,
            "player with {rows} rows: {height} != {expected}"
        );
        heights.push(height);
    }
    assert!(
        heights.windows(2).all(|pair| pair[0] < pair[1]),
        "comfort ceilings must grow strictly monotonically: {heights:?}"
    );

    // An 8-row player declares no ceiling and grows past the 7-row cap.
    assert_eq!(classic_bounds("player", (48, 8)).preferred_max_h, None);
    let eight = classic_with_player_rows(8);
    let eight_layout = solve_stage_tracks_bounded(
        &eight.items,
        &eight.tabs,
        CanvasResizeMode::FollowNoOverflow,
        stage,
        classic_bounds,
    );
    let (_, _, _, eight_h) = eight_layout.rect_pixel_bounds(eight.items[2].rect());
    assert!(eight_h > 196.0, "unclamped 8-row player height {eight_h}");

    // Sharing the player band with an uncapped sibling removes the cap entirely.
    let mut shared = WorkspaceState::from_preset(LayoutPresetId::ClassicWorkbench);
    shared.items[2] = block("preset-classic-player", "tab-player-live", 0, 28, 24, 4);
    shared.tabs.insert(
        "tab-springboard-sibling".to_owned(),
        tab("tab-springboard-sibling", "spectrum", "live"),
    );
    shared.items.push(block(
        "preset-classic-player-sibling",
        "tab-springboard-sibling",
        24,
        28,
        24,
        4,
    ));
    let shared_layout = solve_stage_tracks_bounded(
        &shared.items,
        &shared.tabs,
        CanvasResizeMode::FollowNoOverflow,
        stage,
        classic_bounds,
    );
    let (_, _, _, shared_player_h) = shared_layout.rect_pixel_bounds(shared.items[2].rect());
    assert!(
        shared_player_h > 96.5,
        "uncapped sibling must lift the 96px cap, got {shared_player_h}"
    );
}

#[test]
fn solve_grid_dodge_nearest_resolves_wide_player_over_tall_blocks_without_deadlock() {
    let tabs = tabs_map(vec![
        tab("t-player", "player", "live"),
        tab("t-library", "library", "main"),
        tab("t-lyrics", "lyrics.live", "live"),
    ]);
    let rest = vec![
        block("player", "t-player", 0, 28, 48, 4),
        block("library", "t-library", 0, 0, 32, 28),
        block("lyrics", "t-lyrics", 32, 0, 16, 28),
    ];
    let stage = CanvasSizePx {
        width: 1280,
        height: 720,
    };
    let desired = GridRect::new(0, 10, 48, 4);

    // Exact dodge is infeasible: a 28-row block cannot slide below a 4-row bar at row 10.
    assert!(
        solve_grid_dodge(
            &rest,
            &tabs,
            "player",
            desired,
            CanvasResizeMode::FollowNoOverflow,
            stage,
            spec_min_size,
        )
        .is_none()
    );

    let solved = solve_grid_dodge_nearest(
        &rest,
        &tabs,
        "player",
        desired,
        CanvasResizeMode::FollowNoOverflow,
        stage,
        spec_min_size,
    )
    .expect("nearest feasible placement exists at the grid top");

    assert_no_overlaps(&solved);
    for item in &solved {
        assert!(
            item.rect().fits_in(GRID_COLS, GRID_ROWS),
            "{} out of grid bounds: {:?}",
            item.id(),
            item.rect()
        );
    }
    let player = solved
        .iter()
        .find(|item| item.id() == "player")
        .expect("player remains in the layout");
    assert_eq!(player.rect(), GridRect::new(0, 0, 48, 4));
    for id in ["library", "lyrics"] {
        let tall = solved
            .iter()
            .find(|item| item.id() == id)
            .expect("tall block remains in the layout");
        assert_eq!(tall.rect().row, 4, "{id} must drop below the player bar");
        assert_eq!(tall.rect().bottom(), GRID_ROWS);
    }
}

#[test]
#[ignore = "benchmark: canvas solver hot paths"]
fn bench_canvas_solver_hot_paths() {
    use std::time::Instant;
    let tabs = tabs_map(vec![
        tab("t-player", "player", "live"),
        tab("t-library", "library", "main"),
        tab("t-lyrics", "lyrics.live", "live"),
        tab("t-chat", "chat", "ai"),
        tab("t-cover", "cover-viewer", "cover"),
        tab("t-props", "properties", "props"),
        tab("t-spec", "spectrum", "spec"),
        tab("t-peak", "peak-meter", "peak"),
    ]);
    let items = vec![
        block("library", "t-library", 0, 0, 24, 24),
        block("chat", "t-chat", 24, 0, 12, 16),
        block("lyrics", "t-lyrics", 36, 0, 12, 16),
        block("cover", "t-cover", 24, 16, 12, 8),
        block("props", "t-props", 36, 16, 12, 8),
        block("spec", "t-spec", 0, 24, 16, 4),
        block("peak", "t-peak", 16, 24, 16, 4),
        block("player", "t-player", 0, 28, 48, 4),
    ];
    let narrow_stage = CanvasSizePx {
        width: 960,
        height: 600,
    };
    let wide_stage = CanvasSizePx {
        width: 1280,
        height: 720,
    };
    let bounded_fn = |plugin: &str, span: (u16, u16)| {
        let (min_w, min_h) = spec_min_size(plugin, span);
        ItemSizeBounds {
            min_w,
            min_h,
            preferred_max_h: (plugin == "player").then_some(72),
        }
    };

    let t0 = Instant::now();
    for _ in 0..10_000 {
        let layout = solve_stage_tracks_bounded(
            &items,
            &tabs,
            CanvasResizeMode::FollowNoOverflow,
            narrow_stage,
            bounded_fn,
        );
        std::hint::black_box(layout);
    }
    let tracks_narrow_us = t0.elapsed().as_micros();

    let t0 = Instant::now();
    for _ in 0..10_000 {
        let min = compute_min_stage_pixels(
            &items,
            &tabs,
            CanvasResizeMode::FollowNoOverflow,
            spec_min_size,
        );
        std::hint::black_box(min);
    }
    let min_stage_us = t0.elapsed().as_micros();

    // Infeasible direct drop exercises the 96-candidate nearest search
    let rest3 = vec![
        block("player", "t-player", 0, 28, 48, 4),
        block("library", "t-library", 0, 0, 32, 28),
        block("lyrics", "t-lyrics", 32, 0, 16, 28),
    ];
    let desired = GridRect::new(0, 10, 48, 4);
    let t0 = Instant::now();
    for _ in 0..1_000 {
        let solved = solve_grid_dodge_nearest(
            &rest3,
            &tabs,
            "player",
            desired,
            CanvasResizeMode::FollowNoOverflow,
            wide_stage,
            spec_min_size,
        );
        std::hint::black_box(solved);
    }
    let dodge_nearest_3_us = t0.elapsed().as_micros();

    let t0 = Instant::now();
    for _ in 0..500 {
        let solved = solve_grid_dodge_nearest(
            &items,
            &tabs,
            "player",
            GridRect::new(0, 12, 48, 4),
            CanvasResizeMode::FollowNoOverflow,
            wide_stage,
            spec_min_size,
        );
        std::hint::black_box(solved);
    }
    let dodge_nearest_8_us = t0.elapsed().as_micros();

    println!(
        "\n=== CANVAS SOLVER BENCHMARK ===\n\
         solve_stage_tracks_bounded_narrow_10k_us={tracks_narrow_us} ({:.2} us/call)\n\
         compute_min_stage_pixels_10k_us={min_stage_us} ({:.2} us/call)\n\
         solve_grid_dodge_nearest_3items_1k_us={dodge_nearest_3_us} ({:.2} us/call)\n\
         solve_grid_dodge_nearest_8items_500_us={dodge_nearest_8_us} ({:.2} us/call)",
        tracks_narrow_us as f64 / 10_000.0,
        min_stage_us as f64 / 10_000.0,
        dodge_nearest_3_us as f64 / 1_000.0,
        dodge_nearest_8_us as f64 / 500.0,
    );
}
