//! Deterministic complexity guards for the `rv-db` import, rescan and library-query paths.
//!
//! Timing a workload at several sizes cannot catch an O(N²) regression on shared CI
//! runners; `docs/project-decisions.md` #15 records a 20× spread between runs. These tests
//! count work instead, so they give the same numbers on every run and every machine:
//!
//! * **SQLite VM instructions.** A progress handler fires on every virtual-machine
//!   instruction the connection executes during one repository call: each statement, each
//!   trigger program and each FTS5 shadow-table statement. Every operation runs against a
//!   library of [`BASE_TRACKS`] and of [`SCALE`] × [`BASE_TRACKS`] tracks, and the larger
//!   count must stay within [`GROWTH_TOLERANCE`] × [`SCALE`] of the smaller one. A nested
//!   scan (a lookup that lost its index, a per-row trigger that scans) grows by `SCALE²`.
//! * **Statement executions.** A library query runs the same statements however large the
//!   library is, so a per-row follow-up query (N+1) fails even though it is only linear.
//! * **Query plans.** The SQL text the repository actually ran is captured from the trace
//!   hook and passed to `EXPLAIN QUERY PLAN`: keyed lookups must `SEARCH` their index, no
//!   statement may need an automatic index, and pages sorted by an indexed column must not
//!   sort in a temporary B-tree. SQL is captured rather than copied, so a change to the
//!   generated SQL is checked too.
//!
//! The work counts cover SQLite only. Rust-side loops in the repository are not counted;
//! the ignored wall-clock benchmarks in `perf_benchmarks.rs` still cover them locally.

#[path = "support/library_fixture.rs"]
mod library_fixture;

use library_fixture::make_tracks;
use rusqlite::StatementStatus;
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use rusqlite::types::Null;
use rv_core::{
    LibraryFilters, LibraryQuery, LibraryView, PasteMode, PasteTracksParams, ReorderWorklistParams,
    SortDir, SortField, SortSpec, WorklistReorder,
};
use rv_db::{LibraryDatabase, LibraryRepository};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Tracks in the smaller library. Large enough that per-track work dwarfs fixed costs.
const BASE_TRACKS: usize = 2_000;
/// The larger library holds `SCALE` times as many tracks.
const SCALE: usize = 4;
/// Largest accepted `work(SCALE·N) / (SCALE · work(N))`.
///
/// The counts are exact, so this is not noise headroom. It admits N·log N growth, which
/// is `log(8000) / log(2000) ≈ 1.18` here, and rejects any growth faster than about
/// N^1.16. A quadratic term fails once it is more than about 8% of the work at N.
const GROWTH_TOLERANCE: f64 = 1.25;

/// One statement execution reported by SQLite's profile trace.
struct Execution {
    sql: String,
    auto_index_rows: i32,
}

/// The SQLite work one repository call did.
struct Cost {
    vm_steps: u64,
    executions: Vec<Execution>,
}

/// Runs `operation` with an instruction counter and a statement trace on `db`'s connection.
fn measure<T>(db: &LibraryDatabase, operation: impl FnOnce() -> T) -> (T, Cost) {
    let steps = Arc::new(AtomicU64::new(0));
    let executions = Arc::new(Mutex::new(Vec::new()));
    {
        let steps = Arc::clone(&steps);
        let executions = Arc::clone(&executions);
        db.with_conn_mut(|conn| {
            // Called once per VM instruction; the bundled SQLite catches up with every
            // skipped instruction before a statement returns, so the count is exact.
            conn.progress_handler(
                1,
                Some(move || {
                    steps.fetch_add(1, Ordering::Relaxed);
                    false
                }),
            )?;
            conn.trace_v2(
                TraceEventCodes::SQLITE_TRACE_PROFILE,
                Some(move |event: TraceEvent<'_>| {
                    if let TraceEvent::Profile(stmt, _) = event {
                        executions.lock().expect("trace log").push(Execution {
                            sql: stmt.sql().into_owned(),
                            auto_index_rows: stmt.get_status(StatementStatus::AutoIndex),
                        });
                    }
                }),
            )?;
            Ok(())
        })
        .expect("attach SQLite meters");
    }
    let value = operation();
    db.with_conn_mut(|conn| {
        conn.progress_handler(0, None::<fn() -> bool>)?;
        conn.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)?;
        Ok(())
    })
    .expect("detach SQLite meters");
    let executions = std::mem::take(&mut *executions.lock().expect("trace log"));
    let cost = Cost {
        vm_steps: steps.load(Ordering::Relaxed),
        executions,
    };
    (value, cost)
}

/// Statements the repository wrote, as opposed to FTS5 shadow-table statements, pragmas,
/// transaction control and the bulk path's trigger DDL.
fn is_repository_statement(sql: &str) -> bool {
    let keyword = sql
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !sql.contains("'main'.")
        && !matches!(
            keyword.as_str(),
            "" | "PRAGMA"
                | "BEGIN"
                | "COMMIT"
                | "END"
                | "ROLLBACK"
                | "SAVEPOINT"
                | "RELEASE"
                | "CREATE"
                | "DROP"
        )
}

impl Cost {
    /// How often each repository statement ran.
    fn statement_runs(&self) -> BTreeMap<&str, usize> {
        let mut runs = BTreeMap::new();
        for execution in &self.executions {
            if is_repository_statement(&execution.sql) {
                *runs.entry(execution.sql.as_str()).or_default() += 1;
            }
        }
        runs
    }
}

fn query_plan(db: &LibraryDatabase, sql: &str) -> Vec<String> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let unbound = std::iter::repeat_n(Null, stmt.parameter_count());
        let plan = stmt
            .query_map(rusqlite::params_from_iter(unbound), |row| {
                row.get::<_, String>(3)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(plan)
    })
    .expect("EXPLAIN QUERY PLAN")
}

fn abbreviate(sql: &str) -> String {
    let flat = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(160) {
        Some((cut, _)) => format!("{}…", &flat[..cut]),
        None => flat,
    }
}

/// What an operation's statements must look like, beyond growing linearly.
#[derive(Clone, Copy)]
struct Op {
    name: &'static str,
    /// Reads run the same statements at every library size.
    read_only: bool,
    /// Only a full-text match may sort its hits in a temporary B-tree; every other page
    /// is ordered by an index.
    temp_btree_allowed: bool,
    /// Plan fragments the operation's statements must contain, such as an index key.
    plan_must_contain: &'static [&'static str],
}

const IMPORT: Op = Op {
    name: "import into an empty library",
    read_only: false,
    temp_btree_allowed: false,
    plan_must_contain: &[],
};
const RESCAN_UNCHANGED: Op = Op {
    name: "rescan of unchanged tracks",
    read_only: false,
    temp_btree_allowed: false,
    plan_must_contain: &["(track_key=?)"],
};
const ADD_TO_WORKLIST: Op = Op {
    name: "add every track to a worklist",
    read_only: false,
    temp_btree_allowed: false,
    plan_must_contain: &["(worklist_id=?)"],
};
const TEXT_SEARCH_PAGE: Op = Op {
    name: "full-text search page",
    read_only: true,
    temp_btree_allowed: true,
    plan_must_contain: &["INTEGER PRIMARY KEY (rowid=?)"],
};
const DEFAULT_ORDER_PAGE: Op = Op {
    name: "deep page in default order",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["USING INDEX tracks_contract_order"],
};
const WORKLIST_PAGE: Op = Op {
    name: "deep worklist page in default order",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["(worklist_id=? AND track_id=?)"],
};
const WORKLIST_POSITION_PAGE: Op = Op {
    name: "deep worklist page by position",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["(worklist_id=?)", "INTEGER PRIMARY KEY (rowid=?)"],
};
const FORMAT_FILTER_PAGE: Op = Op {
    name: "format-filtered page by path",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["(container=?)"],
};
const TITLE_ASC_PAGE: Op = Op {
    name: "deep page by title",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_title_id"],
};
const TITLE_DESC_PAGE: Op = Op {
    name: "deep page by title, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_title_desc_id"],
};
const ARTIST_ASC_PAGE: Op = Op {
    name: "deep page by artist",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_artist_idx"],
};
const ARTIST_DESC_PAGE: Op = Op {
    name: "deep page by artist, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_artist_desc_id"],
};
const ALBUM_ASC_PAGE: Op = Op {
    name: "deep page by album",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_album_id"],
};
const ALBUM_DESC_PAGE: Op = Op {
    name: "deep page by album, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_album_desc_id"],
};
const ALBUM_ARTIST_ASC_PAGE: Op = Op {
    name: "deep page by album artist",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_album_artist_id"],
};
const ALBUM_ARTIST_DESC_PAGE: Op = Op {
    name: "deep page by album artist, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_album_artist_desc_id"],
};
const DURATION_ASC_PAGE: Op = Op {
    name: "deep page by duration",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_duration_id"],
};
const DURATION_DESC_PAGE: Op = Op {
    name: "deep page by duration, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_duration_desc_id"],
};
const FORMAT_ASC_PAGE: Op = Op {
    name: "deep page by format",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_container_id"],
};
const FORMAT_DESC_PAGE: Op = Op {
    name: "deep page by format, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_container_desc_id"],
};
const ADDED_AT_ASC_PAGE: Op = Op {
    name: "deep page by added_at",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_added_at_idx"],
};
const ADDED_AT_DESC_PAGE: Op = Op {
    name: "deep page by added_at, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_added_desc_id"],
};
const PATH_ASC_PAGE: Op = Op {
    name: "deep page by path",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_path_id"],
};
const PATH_DESC_PAGE: Op = Op {
    name: "deep page by path, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_path_desc_id"],
};
const YEAR_ASC_PAGE: Op = Op {
    name: "deep page by year",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_year_id"],
};
const YEAR_DESC_PAGE: Op = Op {
    name: "deep page by year, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_year_desc_id"],
};
const DISC_ASC_PAGE: Op = Op {
    name: "deep page by disc number",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_disc_no_id"],
};
const DISC_DESC_PAGE: Op = Op {
    name: "deep page by disc number, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_disc_no_desc_id"],
};
const TRACK_NO_ASC_PAGE: Op = Op {
    name: "deep page by track number",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_track_no_id"],
};
const TRACK_NO_DESC_PAGE: Op = Op {
    name: "deep page by track number, descending",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["tracks_track_no_desc_id"],
};
const NEEDS_ATTENTION_PAGE: Op = Op {
    name: "needs-attention view page",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &[
        "USING INDEX tracks_contract_order",
        "COVERING INDEX tracks_id_facet_cover",
    ],
};
const MISSING_VIEW_PAGE: Op = Op {
    name: "missing view page",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &[
        "USING INDEX tracks_contract_order",
        "COVERING INDEX tracks_missing_idx",
    ],
};
const RECENTLY_ADDED_PAGE: Op = Op {
    name: "recently-added view page",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &[
        "USING INDEX tracks_contract_order",
        "COVERING INDEX tracks_added_at_idx",
    ],
};
const UNSCOPED_STATS: Op = Op {
    name: "unscoped library counts and overview",
    read_only: true,
    temp_btree_allowed: true,
    plan_must_contain: &["tracks USING "],
};
const WORKLIST_TRACK_IDS: Op = Op {
    name: "worklist ids in manual order",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["COVERING INDEX worklist_tracks_worklist_position (worklist_id=?)"],
};
const QUERY_TRACK_IDS: Op = Op {
    name: "every matching id in default order",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["COVERING INDEX tracks_contract_order"],
};
const QUERY_TRACK_IDS_BY_POSITION: Op = Op {
    name: "every worklist id by position",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["(worklist_id=?)"],
};
const MEMBERSHIP_COUNTS: Op = Op {
    name: "worklist membership counts of a selection",
    read_only: true,
    temp_btree_allowed: false,
    plan_must_contain: &["COVERING INDEX worklist_tracks_track_worklist (track_id=?)"],
};
const WORKLIST_STATS: Op = Op {
    name: "worklist counts and overview",
    read_only: true,
    // `GROUP BY "container"` sorts the scoped rows; there is no order an index could give.
    temp_btree_allowed: true,
    plan_must_contain: &["(worklist_id=?"],
};
const PASTE_INTO_WORKLIST: Op = Op {
    name: "paste a quarter of the library mid-worklist",
    read_only: false,
    temp_btree_allowed: false,
    plan_must_contain: &[
        "COVERING INDEX worklist_tracks_worklist_position (worklist_id=?)",
        "INTEGER PRIMARY KEY (rowid=?)",
    ],
};
const REORDER_VISIBLE: Op = Op {
    name: "move a quarter of a worklist through the view",
    read_only: false,
    temp_btree_allowed: false,
    plan_must_contain: &["(worklist_id=? AND track_id=?)"],
};
const REORDER_ONE_TO_END: Op = Op {
    name: "move one track to the end of a worklist",
    read_only: false,
    temp_btree_allowed: false,
    plan_must_contain: &["(worklist_id=? AND track_id=?)"],
};
const RESTORE_ORDER: Op = Op {
    name: "undo a worklist reorder",
    read_only: false,
    temp_btree_allowed: false,
    plan_must_contain: &["(worklist_id=? AND track_id=?)"],
};
const CUT_PASTE: Op = Op {
    name: "cut half a worklist into another",
    read_only: false,
    temp_btree_allowed: false,
    plan_must_contain: &[
        "COVERING INDEX worklist_tracks_track_worklist (track_id=? AND worklist_id=?)",
    ],
};
const RESCAN_WITH_NEW_FILES: Op = Op {
    name: "rescan that finds a quarter more files",
    read_only: false,
    temp_btree_allowed: false,
    plan_must_contain: &["(track_key=?)", "(rowid>?)"],
};

/// Runs every operation against a fresh library of `tracks` tracks.
fn run_workload(tracks: usize) -> (LibraryDatabase, Vec<(Op, Cost)>) {
    let library = make_tracks(tracks);
    let db = LibraryDatabase::open_in_memory().expect("memory database");
    let repo = LibraryRepository::new(db.clone());
    let mut costs = Vec::new();

    let (report, cost) = measure(&db, || repo.upsert_tracks(&library).expect("import"));
    assert_eq!((report.inserted, report.updated), (tracks as i64, 0));
    costs.push((IMPORT, cost));

    let (report, cost) = measure(&db, || repo.upsert_tracks(&library).expect("rescan"));
    assert_eq!((report.inserted, report.updated), (0, tracks as i64));
    costs.push((RESCAN_UNCHANGED, cost));

    let ids: Vec<i64> = library
        .iter()
        .map(|track| report.track_ids_by_key[&track.track_key])
        .collect();
    let worklist = repo
        .create_worklist("Complexity", None)
        .expect("worklist")
        .id;
    let (added, cost) = measure(&db, || {
        repo.add_tracks_to_worklist(worklist, &ids)
            .expect("add to worklist")
    });
    assert_eq!(added, tracks);
    costs.push((ADD_TO_WORKLIST, cost));

    let mut page = |op: Op, query: LibraryQuery, total: usize| {
        let (page, cost) = measure(&db, || repo.query_tracks(&query).expect(op.name));
        assert_eq!(page.total, total as i64, "{}", op.name);
        assert_eq!(page.rows.len(), 100, "{}", op.name);
        costs.push((op, cost));
    };
    // Every fifth title contains "Symphony"; the offset keeps the page off the first rows.
    page(
        TEXT_SEARCH_PAGE,
        LibraryQuery {
            text: Some("Symphony".to_owned()),
            offset: Some((tracks / 10) as i64),
            limit: Some(100),
            ..LibraryQuery::default()
        },
        tracks / 5,
    );
    page(
        DEFAULT_ORDER_PAGE,
        LibraryQuery {
            offset: Some((tracks / 2) as i64),
            limit: Some(100),
            ..LibraryQuery::default()
        },
        tracks,
    );
    page(
        WORKLIST_PAGE,
        LibraryQuery {
            worklist_id: Some(worklist),
            offset: Some((tracks / 2) as i64),
            limit: Some(100),
            ..LibraryQuery::default()
        },
        tracks,
    );
    page(
        WORKLIST_POSITION_PAGE,
        LibraryQuery {
            worklist_id: Some(worklist),
            sort: Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            }),
            offset: Some((tracks / 2) as i64),
            limit: Some(100),
            ..LibraryQuery::default()
        },
        tracks,
    );
    // One track in five is FLAC.
    page(
        FORMAT_FILTER_PAGE,
        LibraryQuery {
            filters: Some(LibraryFilters {
                format: Some("flac".to_owned()),
                ..LibraryFilters::default()
            }),
            sort: Some(SortSpec {
                field: SortField::Path,
                dir: SortDir::Asc,
            }),
            offset: Some((tracks / 20) as i64),
            limit: Some(100),
            ..LibraryQuery::default()
        },
        tracks / 5,
    );

    for (op, field, dir) in [
        (TITLE_ASC_PAGE, SortField::Title, SortDir::Asc),
        (TITLE_DESC_PAGE, SortField::Title, SortDir::Desc),
        (ARTIST_ASC_PAGE, SortField::Artist, SortDir::Asc),
        (ARTIST_DESC_PAGE, SortField::Artist, SortDir::Desc),
        (ALBUM_ASC_PAGE, SortField::Album, SortDir::Asc),
        (ALBUM_DESC_PAGE, SortField::Album, SortDir::Desc),
        (ALBUM_ARTIST_ASC_PAGE, SortField::AlbumArtist, SortDir::Asc),
        (
            ALBUM_ARTIST_DESC_PAGE,
            SortField::AlbumArtist,
            SortDir::Desc,
        ),
        (DURATION_ASC_PAGE, SortField::Duration, SortDir::Asc),
        (DURATION_DESC_PAGE, SortField::Duration, SortDir::Desc),
        (FORMAT_ASC_PAGE, SortField::Format, SortDir::Asc),
        (FORMAT_DESC_PAGE, SortField::Format, SortDir::Desc),
        (ADDED_AT_ASC_PAGE, SortField::AddedAt, SortDir::Asc),
        (ADDED_AT_DESC_PAGE, SortField::AddedAt, SortDir::Desc),
        (PATH_ASC_PAGE, SortField::Path, SortDir::Asc),
        (PATH_DESC_PAGE, SortField::Path, SortDir::Desc),
        (YEAR_ASC_PAGE, SortField::Year, SortDir::Asc),
        (YEAR_DESC_PAGE, SortField::Year, SortDir::Desc),
        (DISC_ASC_PAGE, SortField::DiscNo, SortDir::Asc),
        (DISC_DESC_PAGE, SortField::DiscNo, SortDir::Desc),
        (TRACK_NO_ASC_PAGE, SortField::TrackNo, SortDir::Asc),
        (TRACK_NO_DESC_PAGE, SortField::TrackNo, SortDir::Desc),
    ] {
        page(
            op,
            LibraryQuery {
                sort: Some(SortSpec { field, dir }),
                offset: Some((tracks / 2) as i64),
                limit: Some(100),
                ..LibraryQuery::default()
            },
            tracks,
        );
    }

    // Half of `make_tracks` lacks cover art (`i % 2 != 0`), so NeedsAttention matches half.
    page(
        NEEDS_ATTENTION_PAGE,
        LibraryQuery {
            view: Some(LibraryView::NeedsAttention),
            offset: Some((tracks / 4) as i64),
            limit: Some(100),
            ..LibraryQuery::default()
        },
        tracks / 2,
    );
    // All tracks are freshly inserted, so RecentlyAdded matches every track.
    page(
        RECENTLY_ADDED_PAGE,
        LibraryQuery {
            view: Some(LibraryView::RecentlyAdded),
            offset: Some((tracks / 2) as i64),
            limit: Some(100),
            ..LibraryQuery::default()
        },
        tracks,
    );
    // Non-zero offset forces both the ordered data scan and the covering `COUNT(*)` query.
    let (missing_page, cost) = measure(&db, || {
        repo.query_tracks(&LibraryQuery {
            view: Some(LibraryView::Missing),
            offset: Some(1),
            limit: Some(100),
            ..LibraryQuery::default()
        })
        .expect(MISSING_VIEW_PAGE.name)
    });
    assert_eq!(missing_page.total, 0);
    assert!(missing_page.rows.is_empty());
    costs.push((MISSING_VIEW_PAGE, cost));

    let (order, cost) = measure(&db, || repo.worklist_track_ids(worklist).expect("ids"));
    assert_eq!(order, ids);
    costs.push((WORKLIST_TRACK_IDS, cost));
    let (all_ids, cost) = measure(&db, || {
        repo.query_track_ids(&LibraryQuery::default())
            .expect("query ids")
    });
    assert_eq!(all_ids.len(), tracks);
    costs.push((QUERY_TRACK_IDS, cost));
    let (by_position, cost) = measure(&db, || {
        repo.query_track_ids(&LibraryQuery {
            worklist_id: Some(worklist),
            sort: Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            }),
            ..LibraryQuery::default()
        })
        .expect("worklist ids by position")
    });
    assert_eq!(by_position, ids);
    costs.push((QUERY_TRACK_IDS_BY_POSITION, cost));

    // Every track is in `worklist`; every second one also in `halves`.
    let halves = repo.create_worklist("Halves", None).expect("worklist").id;
    let every_second: Vec<i64> = ids.iter().step_by(2).copied().collect();
    repo.add_tracks_to_worklist(halves, &every_second)
        .expect("fill halves");
    let (counts, cost) = measure(&db, || {
        repo.worklist_membership_counts(&ids[..tracks / 2])
            .expect("membership counts")
    });
    let counted: Vec<(i64, i64)> = counts
        .iter()
        .map(|count| (count.worklist_id, count.track_count))
        .collect();
    assert_eq!(
        counted,
        [
            (worklist, (tracks / 2) as i64),
            (halves, (tracks / 4) as i64)
        ]
    );
    costs.push((MEMBERSHIP_COUNTS, cost));

    let (counts, cost) = measure(&db, || repo.view_counts(None).expect("unscoped counts"));
    assert_eq!(counts.all, tracks as i64);
    costs.push((UNSCOPED_STATS, cost));

    let (counts, cost) = measure(&db, || repo.view_counts(Some(worklist)).expect("counts"));
    assert_eq!(counts.all, tracks as i64);
    costs.push((WORKLIST_STATS, cost));

    // The odd tracks go into `halves` after its middle member.
    let odd: Vec<i64> = ids.iter().skip(1).step_by(2).copied().collect();
    let pasted_quarter = &odd[..tracks / 4];
    let (pasted, cost) = measure(&db, || {
        repo.paste_worklist_tracks(&PasteTracksParams {
            target_worklist_id: halves,
            source_worklist_id: worklist,
            mode: PasteMode::Copy,
            track_ids: pasted_quarter.to_vec(),
            insert_after_track_id: Some(every_second[every_second.len() / 2]),
            view_order: None,
        })
        .expect("paste")
    });
    assert_eq!(pasted.inserted_track_ids.len(), tracks / 4);
    costs.push((PASTE_INTO_WORKLIST, cost));

    // The second quarter of the view moves behind the third.
    let next: Vec<i64> = [
        &ids[..tracks / 4],
        &ids[tracks / 2..tracks * 3 / 4],
        &ids[tracks / 4..tracks / 2],
        &ids[tracks * 3 / 4..],
    ]
    .concat();
    let (moved, cost) = measure(&db, || {
        repo.reorder_worklist(&ReorderWorklistParams {
            worklist_id: worklist,
            reorder: WorklistReorder::Visible {
                visible: ids.clone(),
                next_visible: next.clone(),
            },
        })
        .expect("reorder")
    });
    assert_eq!(moved.order, next);
    assert!(moved.repositioned_track_ids.len() <= tracks / 2);
    costs.push((REORDER_VISIBLE, cost));

    let mut to_end = next.clone();
    let first = to_end.remove(0);
    to_end.push(first);
    let (one, cost) = measure(&db, || {
        repo.reorder_worklist(&ReorderWorklistParams {
            worklist_id: worklist,
            reorder: WorklistReorder::Exact {
                ordered_track_ids: to_end.clone(),
            },
        })
        .expect("move to end")
    });
    assert_eq!(one.repositioned_track_ids, [first]);
    costs.push((REORDER_ONE_TO_END, cost));

    let (restored, cost) = measure(&db, || {
        repo.reorder_worklist(&ReorderWorklistParams {
            worklist_id: worklist,
            reorder: WorklistReorder::Restore {
                snapshot: ids.clone(),
            },
        })
        .expect("restore")
    });
    assert_eq!(restored.order, ids);
    costs.push((RESTORE_ORDER, cost));

    let (cut, cost) = measure(&db, || {
        repo.paste_worklist_tracks(&PasteTracksParams {
            target_worklist_id: halves,
            source_worklist_id: worklist,
            mode: PasteMode::Cut,
            track_ids: ids[..tracks / 2].to_vec(),
            insert_after_track_id: None,
            view_order: None,
        })
        .expect("cut paste")
    });
    assert_eq!(cut.removed_from_source, (tracks / 2) as i64);
    costs.push((CUT_PASTE, cost));

    let grown = make_tracks(tracks + tracks / 4);
    let (report, cost) = measure(&db, || repo.upsert_tracks(&grown).expect("grown rescan"));
    assert_eq!(
        (report.inserted, report.updated),
        ((tracks / 4) as i64, tracks as i64)
    );
    costs.push((RESCAN_WITH_NEW_FILES, cost));

    (db, costs)
}

/// Checks one operation's plans and returns a description of each violation.
fn plan_violations(db: &LibraryDatabase, op: Op, cost: &Cost) -> Vec<String> {
    let mut violations = Vec::new();
    let mut all_plans = Vec::new();
    for sql in cost.statement_runs().into_keys() {
        let plan = query_plan(db, sql).join(" | ");
        if plan.contains("AUTOMATIC") {
            violations.push(format!(
                "automatic index: {plan}\n    in {}",
                abbreviate(sql)
            ));
        }
        if !op.temp_btree_allowed && plan.contains("USE TEMP B-TREE") {
            violations.push(format!(
                "temporary B-tree: {plan}\n    in {}",
                abbreviate(sql)
            ));
        }
        all_plans.push(plan);
    }
    for execution in &cost.executions {
        if execution.auto_index_rows > 0 {
            violations.push(format!(
                "{} rows went into an automatic index\n    in {}",
                execution.auto_index_rows,
                abbreviate(&execution.sql)
            ));
        }
    }
    for fragment in op.plan_must_contain {
        if !all_plans.iter().any(|plan| plan.contains(fragment)) {
            violations.push(format!(
                "no plan contains `{fragment}`; plans: {all_plans:#?}"
            ));
        }
    }
    violations
}

fn statement_summary(cost: &Cost) -> String {
    cost.statement_runs()
        .into_iter()
        .map(|(sql, runs)| format!("    {runs:>6} × {}", abbreviate(sql)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Import, rescan, worklist and library-query work grows linearly with the library, and
/// every statement they run uses the index it relies on.
#[test]
fn bulk_insert_and_library_query_work_scales_linearly() {
    let (small_db, small) = run_workload(BASE_TRACKS);
    let (_large_db, large) = run_workload(BASE_TRACKS * SCALE);
    assert_eq!(small.len(), large.len());

    let limit = GROWTH_TOLERANCE * SCALE as f64;
    let mut failures = Vec::new();
    for ((op, small_cost), (large_op, large_cost)) in small.iter().zip(&large) {
        assert_eq!(op.name, large_op.name);
        assert!(
            small_cost.vm_steps > 0,
            "{}: no SQLite work was metered",
            op.name
        );
        let growth = large_cost.vm_steps as f64 / small_cost.vm_steps as f64;
        println!(
            "{:<40} {:>10} → {:>10} VM steps (×{growth:.2})",
            op.name, small_cost.vm_steps, large_cost.vm_steps
        );
        if growth > limit {
            failures.push(format!(
                "{}: VM steps grew ×{growth:.2} for ×{SCALE} tracks ({} → {}; limit ×{limit:.2})\n  \
                 statements at {BASE_TRACKS} tracks:\n{}\n  at {} tracks:\n{}",
                op.name,
                small_cost.vm_steps,
                large_cost.vm_steps,
                statement_summary(small_cost),
                BASE_TRACKS * SCALE,
                statement_summary(large_cost),
            ));
        }
        if op.read_only && small_cost.statement_runs() != large_cost.statement_runs() {
            failures.push(format!(
                "{}: the statements run depend on library size (per-row queries?)\n  \
                 at {BASE_TRACKS} tracks:\n{}\n  at {} tracks:\n{}",
                op.name,
                statement_summary(small_cost),
                BASE_TRACKS * SCALE,
                statement_summary(large_cost),
            ));
        }
        for violation in plan_violations(&small_db, *op, small_cost) {
            failures.push(format!("{}: {violation}", op.name));
        }
    }
    assert!(
        failures.is_empty(),
        "complexity guard failed:\n{}",
        failures.join("\n\n")
    );
}
