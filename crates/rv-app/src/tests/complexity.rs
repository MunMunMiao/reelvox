//! Deterministic complexity guards for the selection summary and the worklist service.
//!
//! Timing these scans at several sizes cannot catch an O(N²) regression on shared CI
//! runners (`docs/project-decisions.md` #15). These tests count work instead, so they
//! give the same numbers on every run and every machine. Each operation runs at
//! [`BASE_TRACKS`] and [`SCALE`] × [`BASE_TRACKS`] tracks, and the larger count must stay
//! within [`GROWTH_TOLERANCE`] × [`SCALE`] of the smaller one.
//!
//! * The selection summary runs in SQLite, so its work is counted in VM instructions, and
//!   it must run the same statements for any selection size (no per-track queries).
//! * The `AppService` worklist APIs (id lists, membership counts, paste, checked reorder) are
//!   counted the same way through the service, so a per-track query added at the service
//!   layer fails too; their read statements must not need an automatic index or a sort.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rusqlite::trace::{TraceEvent, TraceEventCodes};
use rusqlite::types::Null;
use rv_core::{
    LibraryQuery, PasteMode, PasteTracksParams, ReorderWorklistParams, SelectionSharedField,
    SortDir, SortField, SortSpec, WorklistReorder,
};
use rv_db::{LibraryDatabase, LibraryRepository, NewTrack};

/// Tracks in the smaller run.
const BASE_TRACKS: usize = 2_000;
/// The larger run holds `SCALE` times as many tracks.
const SCALE: usize = 4;
/// Largest accepted `work(SCALE·N) / (SCALE · work(N))`. The counts are exact, so this
/// is not noise headroom: it admits N·log N growth and rejects growth faster than about
/// N^1.16. A quadratic term fails once it is more than about 8% of the work at N.
const GROWTH_TOLERANCE: f64 = 1.25;

fn summary_track(index: usize) -> NewTrack {
    let path = format!("/library/{index:06}.flac");
    NewTrack {
        track_key: format!("file:{path}"),
        path,
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: 1_000,
        mtime: 1,
        container: if index.is_multiple_of(3) {
            "mp3"
        } else {
            "flac"
        }
        .to_owned(),
        codec: "flac".to_owned(),
        duration_ms: 1_000,
        bitrate: None,
        sample_rate: None,
        channels: None,
        bit_depth: None,
        title: Some(format!("Track {index}")),
        artist: Some("Artist".to_owned()),
        album: None,
        album_artist: None,
        genre: Some("Jazz".to_owned()),
        year: Some(2020),
        track_no: None,
        track_total: None,
        disc_no: None,
        disc_total: None,
        comment: None,
        // The probe prefix finds no cover, so the summary also runs its first-cover query.
        has_cover: index >= 100 && index.is_multiple_of(2),
        cover_hash: Some("cover".to_owned()),
        tags: BTreeMap::new(),
        writable: true,
        scan_error: None,
    }
}

/// SQLite VM instructions and statement executions for `worklists.selectionSummary` over
/// a worklist of `count` tracks, all of them selected.
fn summary_workload(count: usize) -> (u64, BTreeMap<String, usize>) {
    let db = LibraryDatabase::open_in_memory().expect("memory database");
    let repo = LibraryRepository::new(db.clone());
    let tracks: Vec<NewTrack> = (0..count).map(summary_track).collect();
    let report = repo.upsert_tracks(&tracks).expect("seed tracks");
    let ids: Vec<i64> = tracks
        .iter()
        .map(|track| report.track_ids_by_key[&track.track_key])
        .collect();
    let worklist = db.default_worklist_id();
    repo.add_tracks_to_worklist(worklist, &ids)
        .expect("fill worklist");

    let steps = Arc::new(AtomicU64::new(0));
    let statements = Arc::new(Mutex::new(Vec::new()));
    {
        let steps = Arc::clone(&steps);
        let statements = Arc::clone(&statements);
        db.with_conn_mut(|conn| {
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
                        statements
                            .lock()
                            .expect("trace log")
                            .push(stmt.sql().into_owned());
                    }
                }),
            )?;
            Ok(())
        })
        .expect("attach SQLite meters");
    }
    let summary = repo
        .summarize_worklist_selection(worklist, &ids)
        .expect("summary");
    db.with_conn_mut(|conn| {
        conn.progress_handler(0, None::<fn() -> bool>)?;
        conn.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)?;
        Ok(())
    })
    .expect("detach SQLite meters");

    assert_eq!(summary.count, count as i64);
    assert_eq!(summary.cover.sample_track_id, Some(ids[100]));
    assert_eq!(
        summary.shared_fields.get("genre"),
        Some(&SelectionSharedField::Same {
            value: "Jazz".to_owned()
        })
    );
    assert_eq!(
        summary.shared_fields.get("title"),
        Some(&SelectionSharedField::Mixed)
    );
    let mut runs = BTreeMap::new();
    for sql in statements.lock().expect("trace log").drain(..) {
        if !sql.trim_start().starts_with("PRAGMA") {
            *runs.entry(sql).or_default() += 1;
        }
    }
    (steps.load(Ordering::Relaxed), runs)
}

/// SQLite work one service call did: VM steps and how often each statement ran.
struct ServiceCost {
    name: &'static str,
    read_only: bool,
    steps: u64,
    runs: BTreeMap<String, usize>,
}

fn measure_service<T>(
    db: &LibraryDatabase,
    name: &'static str,
    read_only: bool,
    operation: impl FnOnce() -> T,
) -> (T, ServiceCost) {
    let steps = Arc::new(AtomicU64::new(0));
    let statements = Arc::new(Mutex::new(Vec::new()));
    {
        let steps = Arc::clone(&steps);
        let statements = Arc::clone(&statements);
        db.with_conn_mut(|conn| {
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
                        statements
                            .lock()
                            .expect("trace log")
                            .push(stmt.sql().into_owned());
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
    let mut runs = BTreeMap::new();
    for sql in statements.lock().expect("trace log").drain(..) {
        let keyword = sql
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if !matches!(
            keyword.as_str(),
            "PRAGMA" | "BEGIN" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "RELEASE"
        ) {
            *runs.entry(sql).or_default() += 1;
        }
    }
    let cost = ServiceCost {
        name,
        read_only,
        steps: steps.load(Ordering::Relaxed),
        runs,
    };
    (value, cost)
}

/// Id lists, membership counts, paste and reorder through `AppService` on a worklist of
/// `count` tracks.
fn service_workload(count: usize) -> (LibraryDatabase, Vec<ServiceCost>) {
    let test = super::support::open_app();
    let app = test.app.clone();
    let ids = super::worklists::seed(&app, count);
    let db = app.db().clone();
    let home = db.default_worklist_id();
    let half = app
        .create_worklist(&rv_core::CreateWorklistParams {
            name: "Half".to_owned(),
            insert_at: None,
            watched_root_path: None,
            column_preset_id: None,
        })
        .expect("worklist")
        .id;
    let evens: Vec<i64> = ids.iter().step_by(2).copied().collect();
    app.repo()
        .add_tracks_to_worklist(half, &evens)
        .expect("fill half");
    let mut costs = Vec::new();

    let (order, cost) = measure_service(&db, "service: worklist ids", true, || {
        app.worklist_track_ids_blocking(home).expect("ids")
    });
    assert_eq!(order, ids);
    costs.push(cost);

    let by_position = LibraryQuery {
        worklist_id: Some(home),
        sort: Some(SortSpec {
            field: SortField::WorklistPosition,
            dir: SortDir::Asc,
        }),
        ..LibraryQuery::default()
    };
    let (queue, cost) = measure_service(&db, "service: playback queue ids", true, || {
        app.query_track_ids_blocking(&by_position)
            .expect("queue ids")
    });
    assert_eq!(queue, ids);
    costs.push(cost);

    let (counts, cost) = measure_service(&db, "service: membership counts", true, || {
        app.worklist_membership_counts_blocking(&ids)
            .expect("membership counts")
    });
    assert_eq!(counts.len(), 2);
    assert_eq!(counts[1].track_count, (count / 2) as i64);
    costs.push(cost);

    let odds: Vec<i64> = ids.iter().skip(1).step_by(2).copied().collect();
    let (pasted, cost) = measure_service(&db, "service: paste a quarter", false, || {
        app.paste_worklist_tracks_blocking(&PasteTracksParams {
            target_worklist_id: half,
            source_worklist_id: home,
            mode: PasteMode::Copy,
            track_ids: odds[..count / 4].to_vec(),
            insert_after_track_id: Some(evens[evens.len() / 2]),
            view_order: None,
        })
        .expect("paste")
    });
    assert_eq!(pasted.inserted_track_ids.len(), count / 4);
    costs.push(cost);

    let next: Vec<i64> = [
        &ids[..count / 4],
        &ids[count / 2..count * 3 / 4],
        &ids[count / 4..count / 2],
        &ids[count * 3 / 4..],
    ]
    .concat();
    let (moved, cost) = measure_service(&db, "service: reorder a quarter", false, || {
        app.reorder_worklist_blocking(&ReorderWorklistParams {
            worklist_id: home,
            reorder: WorklistReorder::Visible {
                visible: ids.clone(),
                next_visible: next.clone(),
            },
        })
        .expect("reorder")
    });
    assert_eq!(moved.order, next);
    costs.push(cost);

    let (restored, cost) = measure_service(&db, "service: undo the reorder", false, || {
        app.reorder_worklist_blocking(&ReorderWorklistParams {
            worklist_id: home,
            reorder: WorklistReorder::Restore {
                snapshot: ids.clone(),
            },
        })
        .expect("restore")
    });
    assert_eq!(restored.order, ids);
    costs.push(cost);

    (db, costs)
}

fn plan_violations(db: &LibraryDatabase, cost: &ServiceCost) -> Vec<String> {
    let mut violations = Vec::new();
    for sql in cost.runs.keys() {
        let plan = db
            .with_conn(|conn| {
                let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                let unbound = std::iter::repeat_n(Null, stmt.parameter_count());
                let plan = stmt
                    .query_map(rusqlite::params_from_iter(unbound), |row| {
                        row.get::<_, String>(3)
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(plan.join(" | "))
            })
            .expect("EXPLAIN QUERY PLAN");
        if plan.contains("AUTOMATIC") || (cost.read_only && plan.contains("TEMP B-TREE")) {
            violations.push(format!("{}: {plan}\n    in {sql}", cost.name));
        }
    }
    violations
}

fn growth_failure(name: &str, small: u64, large: u64, unit: &str) -> Option<String> {
    assert!(small > 0, "{name}: no work was counted");
    let growth = large as f64 / small as f64;
    let limit = GROWTH_TOLERANCE * SCALE as f64;
    println!("{name:<48} {small:>10} → {large:>10} {unit} (×{growth:.2})");
    (growth > limit).then(|| {
        format!(
            "{name}: {unit} grew ×{growth:.2} for ×{SCALE} tracks ({small} → {large}; limit ×{limit:.2})"
        )
    })
}

/// Selection-summary work grows linearly with the track count and runs the same statements.
#[test]
fn selection_summary_work_scales_linearly() {
    let mut failures = Vec::new();
    let (small_steps, small_runs) = summary_workload(BASE_TRACKS);
    let (large_steps, large_runs) = summary_workload(BASE_TRACKS * SCALE);
    failures.extend(growth_failure(
        "worklist selection summary",
        small_steps,
        large_steps,
        "SQLite VM steps",
    ));
    if small_runs != large_runs {
        failures.push(format!(
            "worklist selection summary: the statements run depend on the selection size \
             (per-track queries?)\n  at {BASE_TRACKS}: {small_runs:#?}\n  at {}: {large_runs:#?}",
            BASE_TRACKS * SCALE
        ));
    }
    assert!(
        failures.is_empty(),
        "complexity guard failed:\n{}",
        failures.join("\n")
    );
}

/// The `AppService` worklist APIs do linear SQLite work, run the same read statements at
/// every size, and never need an automatic index or (for reads) a sort.
#[test]
fn worklist_service_work_scales_linearly() {
    let (small_db, small) = service_workload(BASE_TRACKS);
    let (_large_db, large) = service_workload(BASE_TRACKS * SCALE);
    assert_eq!(small.len(), large.len());
    let mut failures = Vec::new();
    for (small, large) in small.iter().zip(&large) {
        assert_eq!(small.name, large.name);
        failures.extend(growth_failure(
            small.name,
            small.steps,
            large.steps,
            "SQLite VM steps",
        ));
        if small.read_only && small.runs != large.runs {
            failures.push(format!(
                "{}: the statements run depend on the worklist size\n  at {BASE_TRACKS}: {:#?}\n  at {}: {:#?}",
                small.name,
                small.runs,
                BASE_TRACKS * SCALE,
                large.runs
            ));
        }
        failures.extend(plan_violations(&small_db, small));
    }
    assert!(
        failures.is_empty(),
        "complexity guard failed:\n{}",
        failures.join("\n")
    );
}
