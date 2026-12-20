# Project decisions and AI contribution policy

This permanent register records settled decisions and rejected alternatives so
contributors and AI agents do not reopen them without new evidence. A PR
re-proposing a rejected decision will be closed with a link to the relevant entry.
Read the linked evidence and meet the entry's revisit condition before proposing
an architectural change.

Dates below are the dates these existing decisions were recorded in this register,
not claims about their original adoption dates. Measurement dates are included
where the source records them.

## 1. No Tauri, Electron, or Node frontend

- **Date recorded:** 2026-11-30.
- **Decision:** Keep the pure-Rust GPUI desktop shell. There is no active
  `src-tauri`, npm, Vite, or React frontend. Tauri, Electron, and a Node frontend
  are rejected architectural directions.
- **Why:** The live workspace uses `rv-ui` for GPUI and Rust crates for its
  application services and engines. [desktop-redesign.md](desktop-redesign.md)
  and [README-desktop.md](README-desktop.md) are historical design notes, not
  the current architecture contract.
- **Revisit only if:** The GPUI shell is abandoned outright.
- **Evidence:** [AGENTS.md §1](../AGENTS.md#1-architecture--repository-truth)
  and the [workspace manifest](../Cargo.toml).

## 2. No rv-api crate

- **Date recorded:** 2026-11-30.
- **Decision:** The RPC surface belongs to `rv-app`; do not introduce `rv-api`.
- **Why:** `AppService::dispatch` already implements the RPC methods defined in
  `rv-core`. The historical proposal for `rv-api` does not describe the current
  workspace's application-service boundary.
- **Revisit only if:** The application-service/RPC boundary is deliberately
  replaced and the new architecture requires a separate API crate.
- **Evidence:** [rv-app's crate contract](../crates/rv-app/src/lib.rs),
  [RPC dispatch](../crates/rv-app/src/dispatch.rs), and
  [AGENTS.md §2](../AGENTS.md#2-crate-dependency-tiers--isolation-rules).

## 3. Never commit merged message catalogs

- **Date recorded:** 2026-11-30.
- **Decision:** Store host-area catalogs in `messages/parts/` and plugin-area catalogs in
  `crates/plugins/<id>/messages/` as `<area>.<locale>.json` files.
  Never commit merged `messages/<locale>.json` files.
- **Why:** `rv-i18n/build.rs` validates and merges the parts into
  `$OUT_DIR/messages/<locale>.json` at compile time. Committing that generated
  output would introduce a second copy of the catalogs to keep in sync.
- **Revisit only if:** Build-time catalog generation is replaced by a documented
  requirement that cannot use `$OUT_DIR`, while preserving one authoritative
  source and locale/key/placeholder parity.
- **Evidence:** [Message catalog contract](../messages/README.md),
  [build script](../crates/rv-i18n/build.rs), and [.gitignore](../.gitignore).

## 4. Business modules never hand-roll generic controls

- **Date recorded:** 2026-11-30.
- **Decision:** Use `gpui-component` / `gpui-base` controls. Domain-specific
  Layer-2 wrappers live exclusively in `crates/rv-components/src/` (built on `gpui-base` and `crates/rv-ui-kit/src/cdk/`).
- **Why:** The component contract preserves shared accessibility, focus, RTL,
  theme contrast, and testing behavior. Rule 5 bans legacy generic controls and
  limits documented domain exceptions to zero growth.
- **Revisit only if:** The component architecture contract and its guardrail are
  explicitly replaced together. The dock and table exceptions below have their
  own measured revisit conditions.
- **Evidence:** [AGENTS.md §4](../AGENTS.md#4-100-gpui-kit-0110-testing--ui-quality-contract)
  and [Rule 5](../xtask/src/rules/component.rs).

## 5. The dock splitter stays hand-rolled

- **Date recorded:** 2026-11-30.
- **Decision:** Keep the custom dock resize handles; do not migrate them to
  `gpui-base::resizable::resize_handle`.
- **Why:** The recorded `[DOMAIN_EXCEPTION]` identifies five unconditional
  `Window::refresh()` call sites in the upstream handle's drag path. Its recorded
  projection over 60 drag steps is **117 root renders**, against the required
  **0**. Dock resizing must touch only `DockLayoutSlice` and the affected panel.
- **Revisit only if:** Upstream can redraw the handle without invalidating the
  window, and the 60-step dock regression test still records zero workbench
  notifications and zero root renders.
- **Evidence:** [Dock splitter exception and regression-test reference](../crates/rv-ui/src/layout/panel_resize_handle.rs).

## 6. The track table stays hand-rolled

- **Date recorded:** 2026-11-30; the source also dates its measurement 2026-11-30.
- **Decision:** Keep the custom track table, header, column resize dividers, and
  column reorder behavior; do not migrate them to
  `gpui_component::table::DataTable`.
- **Why:** Over 60 column-resize drag steps, a minimal `DataTable` produced
  **60 parent renders**, while the current table produced the required **0**.
  The component starts GPUI's global active drag and refreshes the window on
  every move, breaking the local-drag rendering contract used by the large table.
- **Revisit only if:** Upstream stops invalidating the window from `TableState`'s
  resize drag and the same comparison records zero parent renders for both tables.
- **Evidence:** [Track-table exception and regression-test reference](../crates/rv-ui/src/library/mod.rs).

## 7. FFmpeg and ffprobe remain external LGPL sidecars

- **Date recorded:** 2026-11-30.
- **Decision:** Run FFmpeg and ffprobe as external LGPL 2.1+ child-process
  sidecars, built with `--disable-gpl` and the audio-only whitelist. Never
  statically link FFmpeg into a workspace crate.
- **Why:** This preserves the repository's process boundary and its documented
  binary distribution, license, and source-offer requirements. Runtime binary
  resolution belongs to `rv-media/src/binaries.rs`.
- **Revisit only if:** The sidecar and licensing policy is explicitly replaced,
  including a review of the resulting distribution and source-offer obligations.
- **Evidence:** [AGENTS.md §6](../AGENTS.md#6-audio-playback--lgpl-ffmpeg-sidecar-governance),
  [binary resolution](../crates/rv-media/src/binaries.rs), and
  [FFmpeg build scripts and license materials](../scripts/build-ffmpeg/).

## 8. No unsafe outside rv-taglib

- **Date recorded:** 2026-11-30.
- **Decision:** Keep all `unsafe` inside `crates/rv-taglib`. Other workspace
  crates declare `#![forbid(unsafe_code)]`; `rv-taglib` exposes only safe Rust APIs.
- **Why:** `rv-taglib` is the sole FFI boundary. Keeping its native operations
  internal and catching C++ exceptions there confines the safety review to that
  boundary. Rule 2 enforces this isolation and rejects public unsafe APIs.
- **Revisit only if:** The FFI isolation architecture is explicitly replaced with
  a reviewed safety boundary and corresponding guardrail changes.
- **Evidence:** [AGENTS.md §2](../AGENTS.md#2-crate-dependency-tiers--isolation-rules)
  and [Rule 2](../xtask/src/rules/unsafe_attr.rs).

## 9. `RUSTSEC-2026-0543` (chrono unmaintained) is an accepted, tracked risk

- **Date recorded:** 2026-11-30.
- **Decision:** `deny.toml` ignores `RUSTSEC-2026-0543` with an explicit reason.
- **Why:** the advisory records that `chrono` is unmaintained; it is not a known
  vulnerability, and cargo-deny reports "no safe upgrade is available". **The
  dependency is not removable by us:** `cargo tree -i chrono --depth 1` shows it is
  pulled in transitively by `gpui-pre`, `gpui-pre-scheduler`, `rmcp`, `rusqlite` and
  `schemars`. The workspace's own use is narrow: `rv_core::now_iso` (`time.rs`)
  formats every wire timestamp, and a few call sites parse or compute dates
  (`rv-core` `tag_value.rs`, `rv-db` `schema.rs`, `rv-ai` `oauth.rs` and `compaction.rs`,
  `rv-secrets` `diagnostics.rs`). Replacing them would not remove the crate from the
  graph and would therefore leave the advisory firing. Migrating our own call sites is
  churn with no supply-chain benefit.
- **Revisit only if:** every transitive dependency drops chrono, or a maintained fork
  is adopted. Do not remove the ignore without one of those, and do not "fix" it by
  rewriting our call sites — that does not change the dependency graph.
- **Evidence:** [deny.toml](../deny.toml) and
  [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543).

## 10. Contract-surface leakage is checked by Rule 8, not `cargo-check-external-types`

- **Date recorded:** 2026-11-30.
- **Decision:** enforce "`rv-core` must not expose a dependency" with Rule 8 inside
  `xtask` (`xtask/src/rules/contract.rs`).
- **Why:** `cargo-check-external-types` 0.5.0 cannot run on this toolchain — it
  requires rustdoc JSON format 57 while nightly emits 61, and stable rustdoc rejects
  the nightly flags it passes. A gate that cannot execute is worse than no gate.
  Rule 8 reads the crate's own dependency names from its manifest and scans a token
  stream, failing on any of: `pub use <dep>::`, and `<dep>::` inside a `pub` item's
  signature — return type, `Result<T, _>` payload, parameter type, struct field,
  tuple field, type alias, or associated const type. Allowlist: `serde`,
  `serde_json`, `thiserror`. No toolchain, no network, ~8 ms.
- **Known limitation (narrowed on 2026-11-30):** the check is syntactic, not type
  resolution. It sees a dependency path where it is written, but **not** a foreign
  type reached through a local alias (`type X = rusqlite::Connection; pub fn f() -> X`),
  a generic parameter, or an inferred return position. Closing that needs a
  type-aware tool.
- **Revisit only if:** `cargo-check-external-types` (or an equivalent) runs on the
  pinned toolchain; then Rule 8 may be retired in favour of it.
- **Evidence:** [`xtask/src/rules/contract.rs`](../xtask/src/rules/contract.rs) and its
  mutation self-tests in `cargo test -p xtask`.

## 11. The workspace is licensed under MIT with `publish = false` retained

- **Date recorded:** 2026-11-30; revised 2026-12-09.
- **Decision:** Reelvox's original code, documentation, built-in skills, and original
  assets are licensed under the MIT License ([`LICENSE`](../LICENSE),
  `Copyright (c) 2026 MunMunMiao`). `[workspace.package]` declares `license = "MIT"`
  while retaining `publish = false`, all workspace members inherit
  `license.workspace = true`, `crates/rig-sqlite-compat` declares `license = "MIT"`,
  and `deny.toml` drops `[licenses] private = { ignore = true }` so `cargo deny check`
  verifies every internal and third-party crate alike. Legacy `CC0-1.0.txt` and
  `PUBLIC-DOMAIN.md` files are removed and forbidden from staged release bundles.
- **Why:** the project adopted MIT to establish a single clear open-source license grant
  across the repository, settings UI, built-in skills, and release bundles while
  continuing to keep internal workspace crates off crates.io (`publish = false`).
- **Consequence:** all original Reelvox files and desktop packages ship under MIT
  alongside unmodified third-party notices (TagLib MPL-1.1, utfcpp BSL-1.0, and
  audio-only FFmpeg/LAME/libopus LGPL-2.1+/LGPL-2.0+/BSD-3-Clause sidecar notices).
- **Revisit only if:** crates are ever published to crates.io (remove `publish = false`)
  or the project changes license terms.
- **Evidence:** [`LICENSE`](../LICENSE), [Cargo.toml](../Cargo.toml),
  [deny.toml](../deny.toml), and [check-bundle-resources.py](../licenses/check-bundle-resources.py).

## 12. One accessibility assertion is knowingly lost until gpui-fast exposes actions

- **Date recorded:** 2026-11-30.
- **Decision:** accept that `command_options_expose_click_and_execute_once` no longer
  asserts that its row exposes the AccessKit `Click` action. The behaviour is still
  covered — the row is found by role, carries the localised label, is not disabled,
  and clicking it executes the command exactly once — but the accessibility-action
  probe is gone.
- **Why:** the old probe used `ElementSnapshot`, which has no action accessor. The
  replacement path, `Window::debug_a11y_tree_json`, serialises only
  `{accesskit_id, children, element_id, source_location, aria}` for each node; a
  dumped `command-list-container` node confirms there is no action data. There is
  therefore no observable surface left for that assertion.
- **Revisit only if:** `ElementSnapshot` gains an action accessor, `debug_a11y_tree_json`
  starts emitting actions, or `gpui_fast::a11y::set_a11y_active_for_tests` becomes
  public (which would also let the test drop its re-exec workaround).
- **Evidence:** [tests.rs](../crates/rv-ui/src/tests.rs) (the comment above the re-exec
  block) and [command_center.rs](../crates/rv-ui/src/layout/command_center.rs).

## 13. Real-time audio behaviour is tested on a virtual clock; only device scheduling is local-only

- **Date recorded:** 2026-12-01; revised 2026-12-02.
- **Decision:** `rv-audio`'s output engine reads time through an injected `EngineClock`
  (`Instant::now` in production, a manual clock in tests), and its state-machine tests
  drive `OutputEngine::on_wake` from a discrete-event simulation (`SimulatedOutput`): the
  loop wakes exactly at the deadline it asked for and a simulated device pulls 10 ms periods.
  Natural-end looping, end-of-queue pause, advance errors, zero idle/paused/stopped wakeups,
  pause-grace suspension at the exact boundary, and resume from the paused frame therefore
  run in CI with exact assertions. Only
  `real_device_stream_stops_callbacks_on_stop_and_pause_grace` (does pausing a cpal stream
  stop the OS callback thread?) and the latency benchmarks in
  `crates/rv-audio/tests/perf_and_stress.rs` carry `#[ignore]`.
- **Why:** the earlier tests asserted wall-clock scheduling of a drain thread ("resumes
  under 50 ms", "at least five ticks in 200 ms"), which shared CI runners cannot provide, so
  they were ignored and CI lost the state machine. Separating *what* the engine does from
  *when* the OS schedules it restores that coverage; the remaining ignored items measure
  the OS and hardware, which only a machine with an audio device can.
- **Consequence:** a regression in real device scheduling or resume latency is caught only by
  `cargo test -p rv-audio -- --ignored` on a machine with audio output.
- **Revisit only if:** CI gains an audio device that schedules callbacks; then un-ignore the
  real-device test and the latency benchmark.
- **Evidence:** `crates/rv-audio/src/player/engine.rs` (`EngineClock`,
  `OutputEngine::on_wake`), `crates/rv-audio/src/player/tests/` (`SimulatedOutput`), and
  mutation checks recorded on 2026-12-02 (a `>=`→`>` grace boundary, a paused loop that keeps
  ticking, a RepeatOne end that does not restart, and a wall-clock deadline each fail the
  suite).

## 14. The RTL wrap-bounds pixel assertion logs upstream overflow instead of failing

- **Date recorded:** 2026-12-02 (root cause traced 2026-12-06; updated 2026-12-09 for `gpui-base 0.13.0`).
- **Decision:** `wrapped_cjk_inline_code_and_rtl_stay_within_wrap_bounds` verifies
  both CJK wrap bounds (`outside_cjk == 0`) and visible RTL glyph rendering
  (`inside_rtl > 20`) strictly on every platform, while logging any `outside_rtl`
  column delta instead of failing on upstream `gpui-base` RTL overflow.
- **Why (traced upstream root cause):** `TextView::markdown` lays out inline-code
  paragraphs via `gpui-base`'s `InlineFlow`, where two sites call `gpui-fast`
  `LineLayout::x_for_index` on visually-reordered RTL runs whose UTF-8 byte
  indices descend:
  1. `ShapedSpan::width_in` checks `glyphs.is_sorted_by_key(|(index, _)| *index)` —
     always `false` for RTL runs — and falls back to `x_for_index`, which scans
     for the first glyph with `glyph.index >= index`. Because RTL glyph 0 has the
     largest byte index, both `x_for_index(start)` and `x_for_index(end)` return
     `0.0 px`, disabling overflow tightening on Linux `cosmic-text`.
  2. Starting in `gpui-base 0.13.0`, `TextView` auto-applies `text_start`
     (`TextAlign::Right`) in RTL (`text_view.rs`), and `layout_measured_flow`
     (`inline_flow.rs`) trims trailing wrap spaces with
     `shaped_line.x_for_index(subtext.len() - trailing)`. For a visually-reordered
     RTL fragment ending in `' '`, glyph 0 is the trailing space at `x = 0.0`, so
     `x_for_index` returns `0.0 px`, dropping the entire final RTL fragment from
     `line_width` and shifting the right-aligned line past the wrap box on macOS
     too (54 device columns at 280 px).
  Adding `.overflow_hidden()` is rejected because it would silently clip Arabic
  text, and forking `gpui-base` inside `reelvox` is not justified.
- **Consequence:** CI verifies on every platform that Arabic fallback glyphs
  render and logs any `outside_rtl` column delta, but does not fail on upstream
  `gpui-base` RTL inline-code overflow until upstream `gpui-base` fixes
  `ShapedSpan::width_in` and `layout_measured_flow` trailing-space trimming for
  bidi/RTL runs.
- **Revisit only if:** `gpui-kit` / `gpui-base` ships an upstream fix for
  bidi/RTL width measurement in `inline_flow.rs` and both macOS and Linux CI
  confirm `outside_rtl == 0`; then restore `assert_eq!(outside_rtl, 0)` on all
  platforms.
- **Evidence:** CI run `46704742802`, job `test (ubuntu-latest)`,
  `gpui-base-0.13.0/src/text/inline_flow.rs:1247-1254,2082-2128`,
  `gpui-base-0.13.0/src/text/text_view.rs:999-1001`, and
  `crates/rv-ui/tests/rendering.rs`.

## 15. Complexity is guarded by deterministic work counts, not wall-clock time

- **Date recorded:** 2026-12-02.
- **Decision:** CI guards algorithmic complexity by counting work at two sizes and requiring
  near-linear growth (≤ 1.25 × the size ratio, which admits N·log N and rejects a quadratic
  term above ~8% of the work):
  - `crates/rv-db/tests/complexity.rs` counts every SQLite VM instruction (a progress handler,
    so triggers and FTS5 shadow tables are included), requires the same set of executed
    statements at both sizes (no N+1), and checks `EXPLAIN QUERY PLAN` of the SQL the
    repository actually ran (no automatic index, no temp B-tree where an index should
    order, the expected index key present).
  - `crates/rv-app/src/tests/complexity.rs` counts the SQLite VM instructions of the selection
    summary and of the `AppService` worklist APIs (id lists, membership counts, paste,
    checked reorder) the same way. The in-memory `TrackSelectionModel` and
    `reorder_selected_in_worklist` it used to count were deleted on 2026-12-02: they had no
    production caller (the UI keeps its own selection slice, and worklist reorders run in
    `rv-db`).

  The wall-clock tests (`bulk_insert_and_library_query_scale_linearly`, the 100k-track runs
  and the DSP benchmark) remain as `#[ignore = "benchmark: …"]` for local measurement.
- **Why:** one CI run sampled `(1000, 60 ms), (2000, 168 ms), (5000, 221 ms), (10000, 1.23 s)`;
  no estimator can fit a line through runner noise of that size. Exact counts are
  reproducible on any machine and fail in milliseconds.
- **Consequence:** CI catches O(N²) regressions in SQL and in the worklist service. Rust-side
  loops in `rv-db`'s repository are not counted; the ignored benchmarks cover them locally.
- **Evidence:** the three mutations recorded on 2026-12-02 (an unindexable worklist join,
  an unindexable `track_key` lookup, a `contains` inside the since-deleted in-memory reorder
  loop) grew ×15.35, ×6.10 and ×15.94 for ×4 tracks against a ×5 limit.

## 16. (number unused)

No decision was recorded as #16: the register went from #15 to #17 when #17 was added.
Later entries keep their numbers so existing links stay valid.

## 17. Normal tag edits write in place; undo restores remain atomic

- **Date recorded:** 2026-12-02.
- **Decision:** Write normal tag and artwork edits in place, then read back the
  normalized metadata for the database refresh and undo receipt. The undo restore
  path still writes a copy and renames it into place only after every field is
  saved and the metadata is read back, so each file restore stays all-or-nothing.
- **Accepted risk:** A crash mid-save can damage a file's tag block. This matches
  lofty, TagLib, mutagen, beets and Picard, which all accept that risk. The undo
  journal reverses a completed batch field by field; it cannot restore a damaged
  byte range.
- **Why:** The old design paid for a full-file copy per edit. On APFS,
  `std::fs::copy` uses a copy-on-write clone, making that cost effectively invisible;
  on ext4, NTFS and exFAT, copying the full audio file is expensive. In-place edits
  also preserve the inode, ownership, permissions, xattrs, ACLs and hard links.
- **Atomic replace sequence (undo restores, CUE writes, transcode publish):**
  write the sibling → `fsync` through a *writable* handle (Windows
  `FlushFileBuffers` requires `GENERIC_WRITE`) → restore permissions (Unix) → rename →
  `fsync` the parent directories (`support::sync_parent_dirs`, batched once per directory
  per operation because Apple's `F_FULLFSYNC` costs ~10 ms; a no-op on Windows, where NTFS
  journals the rename).
- **Revisit only if:** Normal edits must survive a crash without tag damage; that
  requires byte-level recovery beyond the field-level undo journal.
- **Evidence:** [Metadata edit and restore paths](../crates/rv-media/src/metadata_edit.rs)
  and the unchanged unsaved-field rollback test in
  [edit_batch.rs](../crates/rv-media/src/tests/edit_batch.rs).

## 18. UI test waits share a 30-second ceiling

- **Date recorded:** 2026-12-02.
- **Decision:** Use the shared `UI_WAIT` constant for UI test waits previously
  capped at 3 seconds.
- **Why:** The Windows runner needs more than 3 seconds for the async database
  and tag-writing work behind these conditions. Waits return as soon as their
  condition holds; the 30-second ceiling changes patience, not expectations.
- **Evidence:** [Shared UI wait ceiling](../crates/rv-ui/src/tests.rs).

## 19. Worklist positions are spaced keys, not row numbers

- **Date recorded:** 2026-12-02.
- **Decision:** `worklist_tracks.position` is an ordering key. Paste and checked reorder
  (`LibraryRepository::paste_worklist_tracks` / `reorder_worklist`, in
  `crates/rv-db/src/worklist_order.rs`) choose the cheapest of three plans — reuse the
  existing positions in the new order (rewrites only the moved range), keep the longest
  already-ordered run and give the others keys spaced `POSITION_GAP` (65,536) apart with
  local rebalancing, or respace the whole list. Keys may be negative. Nothing may treat a
  raw `position` as a row index; order is always `ORDER BY position, track_id`.
- **Why:** dense `0..n-1` renumbering rewrote every following row on each move — up to
  100k `UPDATE`s for an Alt+↑ near the top of a large worklist. Measured after the change:
  Alt+↑ on a dense list writes 2 rows, moving the first track to the end writes 1, ten
  inserts into a spaced list write 10.
- **Consequence:** the legacy compacting `reorder_worklist_tracks` (used by the
  `worklists.reorderTracks` RPC) still produces dense keys; both shapes order correctly.
- **Evidence:** `crates/rv-db/src/worklist_tests.rs` and the reorder/paste rows of
  `crates/rv-db/tests/complexity.rs`.

## 20. No `PRAGMA optimize` / `ANALYZE` on the library database

- **Date recorded:** 2026-12-02.
- **Decision:** the library database runs without planner statistics.
- **Why:** every hot query has an index chosen for it, and `crates/rv-db/tests/complexity.rs`
  verifies the actual `EXPLAIN QUERY PLAN` of each one without statistics. `ANALYZE` data
  would let production plans diverge from the plans the guard verifies, and the current
  plans are already the intended ones.
- **Revisit only if:** a query appears whose best plan depends on data distribution
  (e.g. a highly skewed column); then add `PRAGMA optimize` and run the complexity guard
  against a database with statistics too.

## 21. UI library writes are atomic, run off the GPUI thread, and reload once

- **Date recorded:** 2026-12-02.
- **Decision:** worklist paste (copy or cut) and reorder are single `AppService` calls
  that commit in one transaction or not at all. `rv-ui` runs them on the background
  executor (`spawn_library_write`). When the write finishes, the UI drains the event
  queue. That consumes the write's own `LibraryChanged`, so each write issues exactly one
  reload, and a reload superseded by a newer one is discarded by revision.
  Reorders carry the order they were computed from. A stale reorder conflicts and writes
  nothing.
- **Why:**
  - The old paste inserted into the target first and then removed from the source, as
    separate steps. A failure in the middle left tracks duplicated or stranded, and the UI
    patched that up with best-effort SQL.
  - Each write also triggered its own reload and then a second one from its echo, so a
    burst of edits reloaded the table several times on the GPUI thread.
- **Consequence:** a failed paste leaves both worklists exactly as they were, rather than
  keeping partial additions in the target.
- **Evidence:** `crates/rv-ui/src/tests/reload_contract.rs`
  (`worklist_writes_reload_once_and_consume_their_own_echo`,
  `reorders_of_one_worklist_never_overlap`),
  `crates/rv-ui/src/library/tests.rs` (`failed_cut_paste_rolls_back_inserts_and_source_removals`),
  and `crates/rv-app/src/tests/worklists.rs`.

## 22. Tag values are free text; writes reject only NUL

- **Date recorded:** 2026-12-02.
- **Decision:**
  - `rv_core::validate_tag_value` has two policies.
  - Every write path enforces `TagValuePolicy::Raw`, which only rejects NUL. `rv-media`
    checks it again in `apply_track_edits`, so UI, RPC and agent callers are all covered.
  - `TagValuePolicy::Structured` covers well-formed `DATE`/`YEAR`, track and disc
    positions, totals and `BPM`. Only the track table's typed cells use it, because they
    parse the text into a number.
- **Why:** real files carry values such as a vinyl side `A1`, `DATE=2019-03-01T12:00`, or
  `TRACKNUMBER=3a`. The full tag editor must round-trip them unchanged, and rejecting them
  on write would make such files impossible to edit.
- **Revisit only if:** a field gains a consumer that needs the structured form. Then
  normalise on read for that consumer, not on write.
- **Evidence:** `crates/rv-core/src/tag_value.rs` tests; UI tests
  `track_common_saves_raw_numeric_and_date_strings` and
  `track_properties_saves_raw_date_with_a_time_zone`.

## 23. "Loopback" means `localhost`, `127.0.0.1` and `::1` only

- **Date recorded:** 2026-12-02.
- **Decision:** `rv_core::is_loopback_host` is the only loopback check. Provider and MCP
  URL validation, OAuth redirects and shell links all use it. It accepts `localhost`,
  `127.0.0.1`, `::1` and `[::1]`, ignoring ASCII case, and nothing else.
- **Why:** there were five copies with different rules. A loopback host may use plain
  HTTP, and it bypasses the system proxy, so the strictest list is the safe one. Other
  `127.0.0.0/8` addresses, `0.0.0.0` and `localhost.` are rare for local model servers.
  RFC 8252 names exactly `127.0.0.1` and `[::1]` for native-app OAuth redirects.
- **Consequence:** a local server reached through another `127.x` address must use HTTPS
  or be entered as `127.0.0.1`/`localhost`.
- **Evidence:** `crates/rv-core/src/net.rs` (`loopback_policy_table`).

## 24. Settings writes are ordered by a revision, not matched by key

- **Date recorded:** 2026-12-02.
- **Decision:**
  - `AppService` bumps a monotonic settings revision, under the settings lock, on every
    committed write.
  - `set_settings` / `reset_settings` return `SettingsSnapshot { settings, revision }`.
  - `SettingsChanged` events carry the same revision.
  - A window applies a snapshot or event only if its revision is newer than the last one it
    applied.
  - Each window has a single settings writer that handles theme, locale, columns, the
    workspace, window bounds and popout positions. It writes off the GPUI thread, one write
    at a time, and the workspace part is debounced by 250 ms. The quit flush cancels any
    background write it overtakes.
- **Why:**
  - The old echo check guessed that an event was "ours" when its keys matched a write in
    flight. That guess failed when two writers touched the same key, or when a write landed
    after an older read.
  - Window bounds were saved by a separate read-modify-write of the stored workspace, which
    could overwrite a pending dock change.
- **Evidence:** `crates/rv-ui/src/tests/settings_contract.rs` and
  `crates/rv-app/src/tests/settings.rs`.

## 25. Real-time audio: a feeder thread fills a 250 ms ring; the callback never waits

- **Date recorded:** 2026-12-02.
- **Decision:**
  - The device callback (`RtOutput::render`, `crates/rv-audio/src/player/render.rs`) only
    pops samples from lock-free `rtrb` rings. It runs ReplayGain, EQ, peak limiting, the RMS
    meter and volume on a fixed-size block.
  - Each voice has an `rv-audio-feed` thread (`player/feed.rs`). It decodes, converts to the
    device format, and keeps the voice's ring full. The ring holds **250 ms**
    (`RING_SECONDS`) and is refilled every 31 ms while playing. The output thread prefills a
    native track's ring before the voice starts; a seek prepares a complete new ring the same
    way.
  - **Underrun policy:** when the ring is empty before the track ends, the callback outputs
    silence for the rest of the period and counts one `buffer_underruns` per period. Before a
    voice's first sample (FFmpeg still starting), an empty ring is silent but not counted.
  - EQ stays on the callback, after conversion to the device rate. Coefficients are compiled
    by the feeder (`EqPlan`) and applied without allocating; at most `MAX_EQ_BANDS` (32)
    bands may be active.
  - The headless drain renders one 20 ms period of the current voice's format per tick, so
    the silent clock runs at real time.
- **Why:**
  - Before this, the callback decoded files, waited on the FFmpeg pipe channel, took the
    decoder mutex on every refill, and compiled EQ coefficients (allocating) when bands
    changed.
  - 250 ms covers a slow disk, a network share or an FFmpeg hiccup at about 94 KB of stereo
    48 kHz per voice.
  - EQ, the meter and volume stay on the callback because on the feeder they would lag the
    audio by up to the ring's 250 ms.
- **Consequences:**
  - A newly decoded track starts with a decoded 250 ms ahead. A load or seek prefills that
    much on the output thread first (a few ms for native formats).
  - EQ now runs at the device rate, after resampling, instead of at the file's rate before
    it. The result is the same below the lower Nyquist frequency, and identical when the
    rates match or in headless playback.
  - EQ changes reach the callback within one 1024-sample DSP block once the feeder runs. The
    engine wakes the feeder on `set_eq_bands` and on resume.
- **Revisit only if:** measured underruns on real hardware with a slow source show 250 ms
  is too short, or a lower-latency EQ/meter path needs a smaller DSP block.
- **Evidence:** `crates/rv-audio/src/player/tests/realtime.rs`: zero (de)allocations through
  playback, EQ changes, seeks, voice switches and underruns; no lock held by another thread
  blocks the render; underrun silence and counting; no stale samples after a seek; the
  end-versus-seek generation handshake. On 2026-12-02 a `Vec` allocation added to the
  callback's refill failed the allocation test.

## 26. Library scans commit as they read; a failed scan keeps its committed batches

- **Date recorded:** 2026-12-02.
- **Decision:**
  - `scan_library_root` / `import_library_paths` stream rows over a bounded channel to one
    writer (`crates/rv-media/src/scan_writer.rs`). The writer commits each batch of
    `batch_size` rows (default 500), together with its worklist membership, in one
    transaction on the blocking pool (`LibraryRepository::upsert_tracks_into_worklist`), and
    commits a partial batch that has waited one second.
  - CUE-sheet tracks reach the writer in sheet order before any standalone file is read, so
    they keep the lower track ids and the first worklist positions.
  - A **cancelled** scan commits every row it read (as before). A **failed** scan (a worker
    panic, a progress callback panic, a database error) keeps the batches already committed
    and drops only the uncommitted remainder; it no longer rolls the whole scan back.
  - Progress events still arrive once per file read; their `added` / `updated` are now the
    rows committed so far instead of 0.
- **Why:** collecting every row before the first write held the whole library in memory
  (100k `NewTrack`s) and made a 30-minute scan all-or-nothing. With streaming, at most
  `2 × batch_size + concurrency` rows are buffered.
- **Consequence:** after a failed scan the library can hold part of the scanned files; the
  next scan completes it (unchanged files are skipped).
- **Revisit only if:** a caller needs scans to be atomic; then stage into a temporary table
  and swap, rather than buffering rows in memory.
- **Evidence:** `crates/rv-media/src/tests/scan_stream.rs`
  (`a_ten_thousand_file_scan_buffers_at_most_two_batches`,
  `a_failed_scan_keeps_its_committed_batches_and_drops_the_partial_one`,
  `a_cancelled_scan_commits_every_row_it_read`).

## 27. Chat history saves are incremental against a row log

- **Date recorded:** 2026-12-02.
- **Decision:**
  - `ChatPersistence::load_stored_messages_logged` returns a `MessageLog` beside the
    messages: per row, its id, a SHA-256 of role and JSON, the message id and `created_at`.
  - `save_stored_messages_logged(log, messages, unchanged_prefix)` serializes only the
    messages after `unchanged_prefix`, inserts messages past the stored rows, updates changed
    rows in place (keeping `created_at` when the message id is unchanged), and deletes a
    stored suffix only when the new history is shorter (compaction, edit/regenerate, a
    cut-off retry, a repair). The agent keeps one log per turn and passes the length it last
    saved, so appending a tool result or the final reply runs a fixed set of statements.
  - Before writing, the save checks that the conversation's last row is still the one the
    log saw; if another writer changed it, the log is re-read and the save repeated.
  - `save_stored_messages` / `save_raw_messages` (no log) keep their contract by reading the
    log first; they stay O(n) and are meant for one-off writes.
- **Why:** every save read and compared every stored message, and a turn saves after each
  tool result, so a long chat cost O(n) rows per save and O(n²) per conversation.
- **Consequence:** a caller that mutates messages before `unchanged_prefix` without passing
  a smaller prefix would leave those rows stale; the agent passes `0` whenever a repair
  rewrote history, and the prompt index otherwise.
- **Evidence:** `crates/rv-ai/tests/chat_persistence_complexity.rs` (equal statements and
  VM-step counts at 100 and 2,000 messages for an appended turn and a rewritten tail).

## 28. SQL lives with the crate that owns the table

- **Date recorded:** 2026-12-02.
- **Decision:**
  - `rv-db` owns the connection, the migrations (every table's DDL) and the library and
    settings tables: `tracks`, `tracks_fts`, `worklists`, `worklist_tracks`, `library_roots`
    and `settings`. It is the only crate that issues SQL against them.
  - An engine crate issues SQL only against tables of its own domain, through
    `LibraryDatabase::with_read` / `with_transaction` (or `with_conn`): `rv-ai` —
    `conversations`, `messages`, `providers`, `mcp_servers`; `rv-media` — the edit journal
    `edit_batches` / `edit_items`. `rv-secrets` owns `encrypted_secrets`; as a tier-1 crate
    it cannot depend on `rv-db` and keeps its own SQL on the shared connection.
    `rig-sqlite-compat` keeps its `rig_*` tables. `rv-app` and `rv-ui` issue no SQL.
  - When another crate needs an owned row inside its own transaction it calls the owner's
    function with that transaction's connection: `rv_db::shared_rows` (agent metadata and
    compaction checkpoints stored as `settings` rows, worklist existence),
    `rv_secrets::delete_namespace_on`. When an owner's operation must touch a caller's
    table, the owner takes a callback: `LibraryRepository::respell_stored_paths(…, on_merge)`
    lets `rv-media` repoint `edit_items` when two spellings of a track merge.
  - Moved on this date: `rv-app`'s settings UPSERT (`SettingsService::set_raw_json`) and its
    selection summarizer (`rv-db/src/selection_summary.rs`, now behind
    `LibraryRepository::summarize_selection`); `rv-media`'s worklist membership checks
    (`first_non_member`, `worklist_member_set`), scan snapshot reads
    (`for_each_track_path` / `_stamp` / `_scan_state`) and Windows path respelling
    (`scan_state.rs`); `rv-ai`'s `settings` and `worklists` reads and writes
    (`shared_rows`) and its `encrypted_secrets` delete.
  - `rusqlite` is a normal dependency of `rv-db`, `rv-secrets` and `rig-sqlite-compat` only.
    `rv-db` re-exports `Connection` and `OptionalExtension` for engine crates' own-table SQL;
    `rv-app`, `rv-ai` and `rv-media` keep `rusqlite` as a dev-dependency for test fixtures and
    the complexity meters.
- **Why:** library SQL was spread over four crates. Index, `prepare_cached` and complexity
  guarantees (#15, #20) could only be checked in `rv-db`, and a schema change had to be
  chased through `rv-app`, `rv-media` and `rv-ai`.
- **Revisit only if:** a crate needs a cross-table query that cannot be expressed as an
  owner function plus a callback without an N+1 pattern; then add the query to the owner.
- **Evidence:** `crates/rv-db/src/shared_rows.rs` and `selection_summary.rs` tests
  (`selection_summary_matches_the_chunked_reference_across_edge_cases`), the unchanged
  `crates/rv-db/tests/complexity.rs`, `crates/rv-app/src/tests/complexity.rs` and
  `crates/rv-ai/tests/chat_persistence_complexity.rs`, and `cue_scan.rs`'s Windows
  respelling tests.

## 29. UI edits store no prose; history is localized when shown

- **Date recorded:** 2026-12-02.
- **Decision:**
  - A UI-originated edit (`EditSource::UiSingle` and `UiBatch`) stores an empty
    `edit_batches.summary`. The batch is described by its source, its items and the title
    each item recorded: `EditBatchDiffItem.title` (wire `title`, optional) is the edited
    track's `TITLE` after the edit, or before it when the edit cleared it.
  - Readers localize at display time (`rv-ui` `ai::write_receipt::localized_batch_summary`):
    a single-track UI edit reads "Edit {title}" (`inspector.edit.summary`, the file name when
    there is no title), a UI batch its kind and track count. Rows written before this keep
    their stored text.
  - `apply_track_edits` requires a non-empty summary only from `EditSource::Agent`. The
    `edit.updateTags` / `edit.setCover` RPCs still require one (wire contract unchanged).
- **Why:** UI edits stored "Edit {title}" in the locale of the moment, so the history became
  mixed-language after a locale switch.
- **Consequence:** an empty UI summary is not a bug; anything that reads `edit_batches`
  directly must localize from `source` and the items.
- **Evidence:** `ui_edits_store_no_prose_and_the_diff_names_the_edited_title` (rv-media),
  `ui_history_rows_localize_at_display_and_legacy_rows_keep_their_text` and
  `track_properties_save_keeps_title_and_localizes_switcher` (rv-ui).

## 30. `AppService` exposes narrow methods; engine handles are test-only

- **Date recorded:** 2026-12-02.
- **Decision:**
  - `AppService::{db, repo, settings_service, secrets, logger, cover_cache, playback_cache,
    providers, skills, persistence, mcp, agent, quit_guard, audio_player}` are `pub(crate)`.
    They are `pub` only with `rv-app`'s `test-support` feature, which `rv-ui`'s
    dev-dependency and `test-support` feature enable for tests, the rendering harness and
    the playground's fixture seeding.
  - The UI uses narrow methods instead: `transport()` (a `PlayerTransport` with queue, load,
    skip, seek, volume and the state stream, but not the engine wiring that follows settings),
    `agent_stored_messages`, `agent_portable_checkpoint`, `providers_get`,
    `cover_cache_status` and `cover_cache_clear`. Each blocking method comes as an `async`
    form on the blocking pool plus a `_blocking` form, like the worklist APIs.
  - `shell_hooks()` stays public: it is the desktop shell boundary, not an engine.
- **Why:** `rv-ui` reached through `AppService` into the database, chat persistence and audio
  engine, so any engine refactor broke the UI and nothing stopped UI code from writing SQL.
- **Consequence:** `rv-app`'s former `tests/perf_benchmarks.rs` now runs as a unit-test module
  (`src/tests/perf_benchmarks.rs`): an integration test could reach the handles only through a
  self dev-dependency, which Rule 1 rejects as a cycle.
- **Enforcement:** a workspace `--all-targets` or test build unifies `test-support` into the
  UI's own build, so the compiler alone does not keep production UI off the handles. Rule 7
  (`xtask/src/rules/process.rs`) rejects `.db()`, `.repo()`, `.persistence()`,
  `.audio_player()` and the other handle calls in production `rv-ui` sources.
- **Evidence:** `cargo check -p rv-ui` (no `test-support`) compiles the UI without the
  handles; `crates/rv-app/src/tests/narrow_api.rs`;
  `engine_handle_calls_are_forbidden_in_production_ui_only` (xtask).

## 31. Batch-rule bounds belong to `rv-media`; the RPC layer adds wire bounds only

- **Date recorded:** 2026-12-02.
- **Decision:** `rv_media::validate_batch_rules` (auto-number `start >= 1` and padding
  `0..=12`, non-empty field lists for find/replace and text cleanup) is the one validator,
  returning `BatchRuleError`. Preview and apply run it, so the UI, RPC and any future caller
  get the same checks. `rv-app` maps each variant to its existing RPC message and adds only the
  JSON-safe-integer bound on `start` that every RPC integer has.
- **Consequence:** a find/replace or text-cleanup rule with no fields is now rejected by
  preview and apply, not only by the RPC parser; the batch-edit panel already refused it.
- **Evidence:** `batch_rule_validator_checks_auto_number_and_field_lists` (rv-media) and the
  unchanged RPC error tests in `crates/rv-app/src/tests/errors.rs`.

## 32. Lints are defined once and only ever tightened

- **Date recorded:** 2026-12-02.
- **Decision:** `[workspace.lints]` in the root `Cargo.toml` and `clippy.toml` are the only
  lint definitions. Every member crate (and `rig-sqlite-compat`) inherits them with
  `[lints] workspace = true` (Rule 1), and every Clippy run in `scripts/guardrails.sh` and CI
  passes only `-D warnings`. Lints are only ever tightened: no member-level override, no `-A`
  or `--cap-lints` in a gate, no suppression widened to land a change.
- **In force:** `missing_debug_implementations`, `clippy::unwrap_used` and `clippy::panic`
  (tests exempt through `allow-*-in-tests`), `clippy::undocumented_unsafe_blocks`, and
  `clippy::allow_attributes` (suppressions are `#[expect]`, so a stale one fails), on top of the
  earlier `unreachable_pub`, print, `dbg!`/`todo!` and await-holding lints.
- **Rejected for now (measured 2026-12-02, production sites):**
  - `clippy::pedantic` as a group: 2,381 sites across 69 lints, mostly
    `must_use_candidate` (438) and `missing_errors_doc` (370). Enabling it would mostly add
    suppressions. Individual pedantic lints may be adopted one at a time.
  - `clippy::indexing_slicing`: 635 sites, 162 in `rv-audio`'s real-time DSP and ring code,
    where `get()` adds a branch per sample on the hot path (decision #25).
  - `clippy::as_conversions`: 370 sites, mostly float↔integer casts in audio and layout that
    have no `From`/`TryFrom` equivalent.
  - `clippy::expect_used`: 188 sites; `expect` with a reason is the accepted way to state an
    invariant once `unwrap` is denied.
  - A workspace-level `unsafe_code = "forbid"`: `rv-taglib` inherits the workspace lints and
    cannot lift a `forbid`; decision #8's crate-root `#![forbid(unsafe_code)]` plus Rule 2
    already enforce the same boundary.
- **Gates:** the `pre-commit` hook runs `guardrails.sh` (Rules 1–9, rustfmt, actionlint); the
  `pre-push` hook runs `guardrails.sh --lint` (every Clippy configuration, the
  `x86_64-pc-windows-gnu` target from macOS/Linux, `cargo machete`). `scripts/install-git-hooks.sh`
  installs them and keeps any previously active hooks running first. CI pins actionlint,
  cargo-deny, cargo-machete and cargo-nextest by version.
- **Revisit only if:** a rejected lint's production count falls low enough that it can be
  enabled without suppressions, or a new crate needs a lint level that differs from the
  workspace (then record why here first).
- **Evidence:** [AGENTS.md §5 and §7](../AGENTS.md#5-state-machine-concurrency-database--i18n-rules),
  `inherits_workspace_lints` in `xtask/src/rules/dag.rs`, `.githooks/`.

## 33. Dock tools are compiled-in workspace plugin crates

- **Date recorded:** 2026-12-03.
- **Decision:** Dock tools are plugins: each implements `rv_plugin_api::Plugin`, registers a contribution
  manifest (panel, row-menu items, commands, settings pages) and is listed in `builtin_plugins()`.
  Plugins are compiled in; there is no runtime, external or third-party plugin loading and no plugin
  on/off switch. Each dock zone is a split tree of tab groups.
- **Why:** New tools must not edit the shell. External loading was researched and rejected: a sandboxed
  WASM guest cannot draw GPUI, so it would need a second, declarative UI vocabulary (Zed, Zellij,
  Raycast); native dynamic libraries need `unsafe` outside `rv-taglib` (decision #8) and Rust has no
  stable ABI; MCP Apps render HTML in an iframe, which GPUI cannot host.
- **Revisit only if:** the product needs third-party plugins.
- **Evidence:** `crates/plugins/`, `crates/rv-plugin-api/`, `crates/rv-ui/src/plugins/`,
  `docs/superpowers/specs/2026-12-03-builtin-plugins-design.md`.

## 34. Reelvox UI v2: Pure `GPUI + gpui-base + rv-ui-kit + rv-components` (zero `gpui-component`), 100% SQLite Configuration & `AppCapabilities` Pruning

- **Date recorded:** 2026-12-14.
- **Decision:**
  1. **`gpui-component` is permanently removed & 4-layer UI split (`gpui-base -> rv-ui-kit -> rv-components -> app/plugins`)**: `gpui-kit` is compiled with `default-features = false` and without `"component"` (`xtask` Rules 1 & 5 ban `gpui-component`, `gpui_component`, and `gpui_kit::component` across every manifest and UI source file). `crates/rv-ui-kit` (Tier 4) owns headless CDK primitives (`rv_ui_kit::cdk`), tokens, `MonoTheme`, elevation, motion, and vector icons; `crates/rv-components` (Tier 5) owns all archival matte styled controls, cascading menus (`MonoMenu` / `MonoSubmenu` / `MonoPopupMenu`), `NavTabs`, `UnderlineTabs`, `MonoAppMenuBar`, `MonoCommand`, `MarkdownText`, `MonoSpinner`, `ShimmerText`, `ChatComposerBar`, and component primitives built on `GPUI + gpui-kit::base + rv_ui_kit::cdk`. Business UI crates (`rv-plugin-api`, `crates/plugins/*`, `rv-ui`) must compose via `rv-components` and may not directly import `rv_ui_kit::cdk::{overlay, dialog, menu, portal}` or call `deferred(` (sole owner: `crates/rv-ui-kit/src/cdk/portal.rs`).
  2. **Zero-gloss archival matte palettes**: `rv-core::tokens` defines 4 WCAG-AA-verified archival matte themes (`ArchivalStone`, `SilverGelatin`, `WalnutBrass`, `PrussianTitanium`) with zero top gloss (`inset_rim_px = 0.0`, `ring_rim = 0.0`) and a crisp `1.5px` zero-blur `Focus-Visible` ring.
  3. **Cascading `•••` overflow menus replace `BlockSettingsPopover`**: `BlockSettingsPopover` is deleted and banned in `xtask`. Every analyzer and studio block places its configuration in a top-right `•••` button backed by true multi-level hover/keyboard cascading `MonoMenu` / `MonoSubmenu`.
  4. **100% SQLite configuration persistence (schema v7)**: Dual-mode playlists (`WorklistMode::{Custom, WatchedFolder}`), `column_presets`, `worklist_column_overrides` (`ON DELETE CASCADE`), 3-protocol AI providers (`Anthropic`, `Openai`, `Google`) + `provider_models` (`UNIQUE(provider_id, model_id)`, zero default-model concept), `skills` & `skill_resources` (`Builtin` untouchable, `User` structured CRUD, `Remote` read-only + scheduled sync), visual-only network MCP servers with `McpAuthKind::Auto`, per-server `McpProxySetting`, and 3-state `McpToolPolicy` (`AlwaysAllow / NeedsApproval / Disabled`), and global `NetworkProxySettings` (`Direct / System / Custom`) all persist in `library.db`.
  5. **Decoupled single-entity multi-window views & permanent `24px` bottom bar**: Popping out a plugin (`音频 → DSP…` `dsp.window`, `cover-viewer.track`, `properties`, `forensics.inspector`) never removes or hollows out its block on the main canvas grid; multiple windows bind to one shared state entity and synchronize in real time. The main window mounts a permanent `24px` bottom status bar with the borderless unified `信号链` (left, including ordered 10-processor DSP stages) and the 3-color aggregate `● MCP` connection indicator (right).
  6. **Cross-platform `AppCapabilities` pruning**: `AppService::app_capabilities()` probes OS window decorations (Wayland CSD vs SSD), platform/FFmpeg codecs (`aac_at` on macOS, `aac_mf` on Windows, `None` on Linux), audio hardware exclusive/DoP/volume support, and OS secret backends once and prunes unavailable controls from menus, settings, transcode encoders, and search indexes.
- **Why:** `gpui-component` imposed fixed shadcn/Windows-like geometry, rem-padding workarounds, and single-level drill popovers that conflicted with Reelvox's archival matte aesthetic, arbitrary-depth cascading menus, and unified 4-level Settings + `UnderlineTabs` architecture.
- **Evidence:** `Cargo.toml`, `xtask/src/rules/{dag,component}.rs`, `crates/rv-core/src/{capabilities,dsp,transcode,net}.rs`, `crates/rv-db/src/migrations.rs`, `crates/rv-ui-kit/`, `crates/rv-components/`, `crates/plugins/`, `crates/rv-ui/`.

## 35. Strict 4-Layer UI Split (`gpui-base -> rv-ui-kit CDK -> rv-components -> app`) & Dialog/Menu `.occlude()` Anti-Penetration Architecture

- **Date recorded:** 2026-12-15.
- **Decision:**
  1. **Strict 4-layer crate DAG with zero compatibility shims**:
     - Tier 4 `crates/rv-ui-kit` owns headless Angular-CDK-style behavior & geometry primitives (`crates/rv-ui-kit/src/cdk/` — 19 modules: `a11y`, `accordion`, `bidi`, `clipboard`, `collections`, `dialog`, `drag_drop`, `layout`, `listbox`, `menu`, `observers`, `overlay`, `platform`, `portal`, `scrolling`, `stepper`, `table`, `text_field`, `tree`), archival tokens/projection (`theme`, `elevation`, `motion`, `icon`), and interaction helpers.
     - Tier 5 `crates/rv-components` owns all archival matte styled Layer-2 components built on `gpui_kit::base` and `rv_ui_kit::cdk`.
     - Tiers 6–8 (`rv-plugin-api`, `rv-plugin-*`, `rv-ui`) consume `rv-components` + non-bypassing `rv_ui_kit` modules. `xtask` Rule 1 enforces strict downward edges (including blocking `rv-ui-kit`/`rv-components` -> `rv-app`); Rule 5 bans retired `crates/rv-ui-kit/src/components/` and direct `rv_ui_kit::cdk::{overlay, dialog, menu, portal}` (plus `cdk::*` / bare `cdk`) imports in business UI crates. Legacy `overlay_layer.rs`, `focus_scope.rs`, and `interaction::WindowDragCapture` shims are deleted.
  2. **Single `deferred(...)` owner**: `crates/rv-ui-kit/src/cdk/portal.rs` (`ElementPortal`) is the sole workspace location permitted to invoke `gpui_kit::deferred(...)` (`DEFERRED_EXCEPTION_CAPS` = empty).
  3. **Dialog/Menu `.occlude()` anti-penetration & transparent-mask architecture**:
     - `ModalDialog` (`layer == 0` `OverlayBackdropMode::DarkScrim`, `layer > 0` `OverlayBackdropMode::Transparent`, plus non-dismissible `AlertDialog` and `CdkDrawerBackdrop`) mounts full-viewport `.occlude()` + `ScrollStrategy::Block` backdrop portals so pointer clicks, hover, and scroll never leak into canvas or workspace elements behind any active dialog layer, while `CdkDialogRef::sync_open` preserves active `FocusTrap` stack ordering across parent re-renders.
     - `AnchoredPopover`, `MonoSelect`, `MonoPopupMenu`, `MonoAppMenuBar` (`.backdrop_top_inset(top_inset)` leaving top menu bar sibling triggers interactive while occluding workspace below), and `ContextPopup` default to `PopoverBackdrop::Transparent` (full-viewport `.occlude()` + `ScrollStrategy::Block` transparent mask that dismisses and swallows outside clicks). Opt-out `.backdrop(PopoverBackdrop::None)` is reserved for non-modal inline popovers such as `chat-skill-popover`. Nested submenus mount on `cdk::menu::MenuStack` + `ElementPortal` with zero duplicate backdrop masks.
- **Why:** Eliminated duplicated focus/overlay/drag implementations across components, made the UI layering boundary mechanically unbypassable via `xtask`, and fixed hover/scroll/click-through penetration across dialogs, stacked modals, selects, context menus, and cascading menus on both `gpui-fast` and `gpui-pre`.
- **Evidence:** `xtask/src/rules/{dag,ui_roots,component,kit_primitives}.rs`, `crates/rv-ui-kit/src/cdk/`, `crates/rv-components/src/{lib,modal_dialog,anchored_popover,context_popup,app_menu_bar,select}.rs`, `crates/rv-components/src/menu/`, `crates/plugins/chat/src/composer.rs`, `crates/rv-ui/src/dialogs/image_viewer_window.rs`.

## AI contribution policy

- A human is the author of record for every change and is accountable for it.
- AI assistance must be disclosed in the PR description.
- Autonomous agents may not open pull requests. A human opens and owns each PR.
- AI-generated review comments may be hidden without discussion.
- Agents must not commit secrets, touch `.claude/` worker logs, or run `git push`.
