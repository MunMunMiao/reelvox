# Two-Tier Plugin Registration, Runtime IDs & Session-Bound Tabs Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace single-tier plugin registration and host-random tab deduplication with a two-tier `PluginModule` → `1..N` `PluginEntry` architecture, declarative track-selection cardinality (`SelectionScope`) that differentiates single-select vs multi-select right-click menus, plugin-owned runtime instance IDs (`TabRecord.run_id`) with automatic Dock `+` menu hiding and host collision management, opt-in dynamic tab titles, and `1 Session = 1 Tab` session binding across all 9 built-in plugins.

**Architecture:** Changes proceed strictly bottom-up along the workspace Cargo DAG (`rv-core` / `rv-app` → `rv-plugin-api` → `crates/plugins/*` → `rv-ui`) so every task compiles and passes its crate tests independently. `TabRecord` retains its immutable UUID `id` for `TabRuntime` view/task/focus/popout affinity while adding `run_id: String` enforced globally unique per `(plugin, run_id)` in `WorkspaceState::validate()`. Each crate exports one `PluginModule` (owning shared settings pages) and `1..N` `PluginEntry` launch forms returning `LaunchPlan { run_id, state, title, zone }`; `WorkbenchState` centralizes deduplication, `on_reopen` state handoff, in-place `rebind_tab_run_id` promotion, and `available_launchers` filtering.

**Tech Stack:** Rust edition 2024 (`resolver = "3"`), `gpui-kit` `0.11.0`, `serde` / `serde_json`, `uuid`, `cargo-nextest`, `xtask` guardrails.

**Spec:** `docs/superpowers/specs/2026-12-07-plugin-registration-and-runtime-id-design.md`

## Global Constraints

- Destructive clean-break only: delete `Plugin`, `PluginManifest`, `PluginManifest::new_tab_command`, `NewTab`, `HostServices::{tabs_of, open_tab, focus_tab}`, and `PluginHost::find_tab` with zero deprecated shims or legacy workspace migration branches.
- Strict crate DAG (`xtask/src/rules/dag.rs`): `rv-core` (Tier 0) exposes no foreign types outside `serde`, `serde_json`, `thiserror` (Rule 8); `rv-plugin-*` (Tier 6) never depend on `rv-ui` or one another; production UI never calls `AppService` engine handles (Rule 7, decision #30) or `std::process::Command::new`.
- `#![forbid(unsafe_code)]` outside `crates/rv-taglib` (Rule 2); `[lints] workspace = true` in every crate; every public type implements `Debug` (`missing_debug_implementations`); zero `unwrap()`/`panic!()` in production code; every UI production module `<= 1200` non-test lines (Rule 3); `.test_support()` before `.track_focus(&handle)` on identified interactive elements.
- 10-locale i18n parity (`xtask/src/rules/i18n.rs`, Rule 4): every new or modified message key in `crates/plugins/*/messages/` or `messages/parts/` must exist across all 10 locales (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`) with matching `{placeholder}` tokens. Never commit merged `messages/<locale>.json` files.
- Never mutate `TabRecord.id` on a live tab (`rebind_tab_run_id` mutates only `TabRecord.run_id`).
- Prefix all non-interactive Cargo commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- **Git hygiene:** The working tree contains pre-existing modified/untracked files; stage ONLY the exact files touched by each task (never `git add -A` or `git add .`).

## Review Focus

1. **Colliding or empty `rebind_tab_run_id` (e.g. `"new"` Chat tab attempting to rebind to `"session:42"` when `"session:42"` already exists in another tab or popout, or empty `""`):** `rebind_tab_run_id` must reject the mutation and return `false` without altering `WorkspaceState`, preserving `(plugin, run_id)` uniqueness, while `ChatView::select_conversation(42)` focuses the already-open `"session:42"` tab instead of creating a duplicate. *(Pinned in Task 1, Task 6 & Task 7)*
2. **Popped-out singleton or session tab (`PopoutWindowKind::Tab`) vs Dock `+` filtering and `run_id` collision:** A tab residing in `workspace.popouts` (removed from `workspace.docks`) is still in `workspace.tabs`, so `available_launchers` must still hide its launcher from Dock `+` / Empty Dock / `"Open Panel >"`, and re-launching that `(entry_id, run_id)` must focus the popout window without spawning a docked duplicate; closing the popout restores the launcher to `+`. *(Pinned in Task 7 & Task 8)*
3. **All 8 no-arg launchers simultaneously active:** When `lyrics.live`, `cover-viewer.live`, `spectrogram.live`, `peak-meter`, `spectrum`, `oscilloscope`, `transcode`, and `chat`'s `"new"` tab are all open, `available_launchers` is empty — Dock Group `+` and Tab Context Menu `"Open Panel"` must render `.disabled(true)` (never popping an empty `PopupMenu`), Empty Dock renders zero launcher buttons without failing, and promoting `chat`'s `"new"` → `"session:1"` immediately re-enables `+` with only `chat`. *(Pinned in Task 7 & Task 8)*
4. **Dirty editor draft protection on `on_reopen` mode switch (`lyrics.track` and `properties`):** Re-invoking `"view"` on an already-open `"track:42"` / `"tracks:42"` tab that currently holds unsaved edits in `Edit` mode must focus the tab while keeping `mode == Edit` and preserving the user's draft text; when clean, `"view"` ↔ `"edit"` switches mode in place. *(Pinned in Task 3, Task 5 & Task 8)*
5. **Permuted, duplicate, and non-positive `track_ids` + single-select vs multi-select right-click menu filtering (`SelectionScope`):** Invoking `cover-viewer.track`, `spectrogram.track`, or `properties` (`SelectionScope::SingleOrMulti`) with `[9, 3, 9]` and `[3, 9]` must produce the identical canonical `run_id` (`"tracks:3,9"`), focusing the existing tab; right-clicking with 2+ tracks selected must completely omit `SelectionScope::SingleOnly` menu items (`lyrics.track`) from the rendered context menu while displaying `SingleOrMulti` items (`cover-viewer.track`, `spectrogram.track`, `properties`, `transcode`). *(Pinned in Task 2, Task 3, Task 4, Task 7 & Task 8)*

---

## File Structure Map

- **Core workspace contract (`crates/rv-core/src/`, `crates/rv-app/src/`):**
  - `crates/rv-core/src/dock_tree.rs` (+ `dock_tree/tests.rs`): add `pub run_id: String` to `TabRecord`; add `pub fn canonical_tracks_run_id(ids: &[i64]) -> Option<String>` helper in `id_set.rs` (re-exported from `rv-core`) so selection-keyed plugins format `"tracks:3,9"` identically.
  - `crates/rv-core/src/workspace.rs`: add `WorkspaceError::{EmptyRunId(String), DuplicateRunId { plugin: String, run_id: String }}`, enforce non-empty unique `(plugin, run_id)` in `WorkspaceState::validate()`, and add `find_tab_by_run_id` / `has_run_id`.
  - `crates/rv-app/src/{validate.rs, tests/shell.rs}`: update `TabRecord` test fixtures and add RPC `sync_workspace` duplicate `run_id` rejection test.
- **Two-tier plugin API (`crates/rv-plugin-api/src/`):**
  - `manifest.rs`: replace `PluginManifest` with `EntryManifest` (including `pub selection: SelectionScope`), `SelectionScope`, `LauncherContribution`, `LaunchPlan`, `ReopenAction`, and replace `CommandContribution.needs_selection: bool` with `pub selection: SelectionScope` + `pub hidden: bool`.
  - `host.rs`: remove `NewTab`, `tabs_of`, `open_tab`, `focus_tab`, `PluginHost::find_tab`; add `has_running_tab`, `rebind_tab_run_id`, `launch_default` on `HostServices`, and `run_id`, `set_title`, `rebind_run_id` on `PluginHost`.
  - `lib.rs` & `tests.rs`: define `PluginModule`, `SimplePluginModule`, `PluginEntry`, re-exports, and contract unit tests.
- **Single-entry built-in plugins (`crates/plugins/{peak-meter,spectrum,oscilloscope,transcode,properties}/src/`):**
  - `peak-meter/src/lib.rs`, `spectrum/src/lib.rs`, `oscilloscope/src/lib.rs`: export `pub fn module() -> Rc<dyn PluginModule>` with `SimplePluginModule`, `selection: SelectionScope::Any`, and singleton `LauncherContribution { run_id: "live", ... }`.
  - `transcode/src/lib.rs`: export `pub fn module() -> Rc<dyn PluginModule>`, singleton `run_id = "queue"`, `selection: SelectionScope::SingleOrMulti` for row menu items, pure no-arg `plan_default` vs selection-aware `plan_command("add")` (`Cmd+T`, `NativeMenuSlot::Edit`, `selection: SelectionScope::Any`) + `on_reopen` conflict handling (`ReopenAction::Stay`).
  - `properties/src/lib.rs`: export `pub fn module() -> Rc<dyn PluginModule>`, `selection: SelectionScope::SingleOrMulti` (`SingleView` for 1 track, `BatchView` for `>= 2` tracks), `launcher: None`, canonical `"tracks:{csv}"` `run_id`, `on_reopen` clean mode switch.
- **Dual-entry split plugins (`crates/plugins/{cover-viewer,spectrogram,lyrics}/`):**
  - `cover-viewer/`: 10-locale `coverViewer.*.json` (`coverViewer.live.name`, `coverViewer.track.name`); split `src/lib.rs` & `src/view.rs` into `"cover-viewer.live"` (`SelectionScope::Any`, `run_id = "live"`) and `"cover-viewer.track"` (`SelectionScope::SingleOrMulti`, single zoomable cover for 1 track & `gallery.rs` grid for `>= 2` tracks, `run_id = "tracks:{csv}"`).
  - `spectrogram/`: 10-locale `spectrogram.*.json` (`spectrogram.live.name`, `spectrogram.track.name`); split `"spectrogram.live"` (`SelectionScope::Any`, `run_id = "live"`) and `"spectrogram.track"` (`SelectionScope::SingleOrMulti`, single-track spectrogram for 1 track & A/B comparison for `>= 2` tracks, `run_id = "tracks:{csv}"`) without `follow: bool` state soup (`<= 1200` lines per file).
  - `lyrics/`: 10-locale `lyrics.*.json` (`lyrics.live.name`, `lyrics.live.open`, `lyrics.live.noLyricsDesc`, `lyrics.track.name`); module `"lyrics"` owns `LyricsSettingsPage` and registers `"lyrics.live"` (`SelectionScope::Any`, `src/live_view.rs`, `LiveLyricsView`, read-only playback follower forwarding Edit to `"lyrics.track"` and omitting Import `.lrc`) + `"lyrics.track"` (`SelectionScope::SingleOnly`, `src/view.rs`, `TrackLyricsView`, single-track `run_id = "track:{id}"` viewer/editor).
- **Session-bound AI Chat (`crates/plugins/chat/src/`):**
  - `lib.rs`, `tab_state.rs`, `loading.rs`, `conversations.rs`, `runs.rs`, `view.rs`, `view_model.rs`, `test_support.rs`: module `"chat"` owns `providers`/`skills`/`mcp` settings pages and entry `"chat"` (`LauncherContribution { run_id: "new" }` + hidden `"open-session"` command); delete `background_conversations`; implement `"new"` → `"session:{id}"` in-place `rebind_run_id`, dynamic `set_title`, session-tab History routing, non-destructive `new_chat`, and tab-closing `delete_active`.
- **Host UI, Playground & Tests (`crates/rv-ui/`):**
  - `src/plugins/{mod.rs, host.rs, tests.rs}`: two-tier `PluginRegistry` (`builtin_modules`, `entry`, `module`, `module_of_entry`, `settings_modules`, `all_launchers`, `available_launchers`) and `WorkbenchHost` updates.
  - `src/state/{docks.rs, tab_lifecycle.rs}`, `src/dock/{group_view.rs, group_view/context_menu.rs, tests.rs}`, `src/{actions.rs, menu.rs}`, `src/layout/command_center.rs`, `src/settings/{mod.rs, plugin_pages.rs, search_results.rs, sidebar.rs}`, `src/{test_support.rs, tests.rs}`, `examples/playground.rs`: unified `execute_entry_launch` pipeline, `rebind_tab_run_id`, `+` / Empty Dock / `"Open Panel >"` dynamic filtering & empty-disable, module-backed settings & tab context menu settings lookup.
  - `tests/plugins/*.rs` & `tests/rendering.rs`: update all 9 plugin test suites and GPU rendering probes; add regression tests for all 5 Review Focus scenarios.

---

### Task 1: `rv-core` & `rv-app` — `TabRecord.run_id`, Canonical Track-Set Run IDs & Workspace Uniqueness Validation

**Files:**
- Modify: `crates/rv-core/src/dock_tree.rs`
- Modify: `crates/rv-core/src/dock_tree/tests.rs`
- Modify: `crates/rv-core/src/id_set.rs`
- Modify: `crates/rv-core/src/workspace.rs`
- Modify: `crates/rv-app/src/validate.rs`
- Modify: `crates/rv-app/src/tests/shell.rs`

**Interfaces:**
- Produces (exported from `rv_core`):
  - `TabRecord { pub id: String, pub plugin: String, pub run_id: String, pub title: Option<String>, pub state: serde_json::Value }`
  - `WorkspaceError::EmptyRunId(String)` (`"empty run_id for tab \"{0}\""`)
  - `WorkspaceError::DuplicateRunId { plugin: String, run_id: String }` (`"duplicate run_id \"{run_id}\" for plugin \"{plugin}\""`)
  - `WorkspaceState::find_tab_by_run_id(&self, plugin: &str, run_id: &str) -> Option<&TabRecord>`
  - `WorkspaceState::has_run_id(&self, plugin: &str, run_id: &str) -> bool`
  - `pub fn canonical_tracks_run_id(ids: &[i64]) -> Option<String>`: filters `id > 0`, sorts, deduplicates, returns `None` if empty or `Some(format!("tracks:{}", joined_csv))` (e.g. `[9, -1, 3, 9]` → `Some("tracks:3,9".into())`).

- [ ] **Step 1: Write failing unit tests in `rv-core` and `rv-app` for `run_id` serialization, `canonical_tracks_run_id`, empty `run_id`, and duplicate `(plugin, run_id)` across docks and popouts**

Add tests in `crates/rv-core/src/workspace.rs`, `crates/rv-core/src/id_set.rs`, and `crates/rv-app/src/validate.rs`:
```rust
// In crates/rv-core/src/id_set.rs:
#[test]
fn canonical_tracks_run_id_filters_sorts_and_dedups() {
    assert_eq!(canonical_tracks_run_id(&[]), None);
    assert_eq!(canonical_tracks_run_id(&[0, -5]), None);
    assert_eq!(
        canonical_tracks_run_id(&[9, 0, 3, 9, -2, 7]),
        Some("tracks:3,7,9".to_owned())
    );
}

// In crates/rv-core/src/workspace.rs:
#[test]
fn validate_rejects_empty_or_duplicate_run_id_across_docks_and_popouts() {
    assert_invalid("empty run_id", |state| {
        state.tabs.get_mut("tab").unwrap().run_id.clear();
    });
    // Same run_id allowed across DIFFERENT plugin entries:
    let mut distinct_plugins = populated();
    distinct_plugins.tabs.get_mut("tab").unwrap().run_id = "live".into();
    distinct_plugins.tabs.get_mut("property").unwrap().run_id = "live".into();
    assert!(distinct_plugins.validate().is_ok());

    // Duplicate (plugin, run_id) between a docked tab ("tab") and a popped-out tab ("property") fails:
    let mut dup = distinct_plugins;
    dup.tabs.get_mut("property").unwrap().plugin = "chat".into();
    assert_eq!(
        dup.validate(),
        Err(WorkspaceError::DuplicateRunId {
            plugin: "chat".into(),
            run_id: "live".into(),
        })
    );
    assert_eq!(
        populated().find_tab_by_run_id("properties", "tracks:9").map(|t| t.id.as_str()),
        Some("property")
    );
}

// In crates/rv-app/src/validate.rs (workspace_tests):
// Assert sync_workspace rejects JSON where two tabs share ("lyrics.live", "live").
```

- [ ] **Step 2: Run `rv-core` and `rv-app` tests to verify failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core -p rv-app workspace`
Expected: FAIL to compile (`TabRecord` has no field `run_id`, `canonical_tracks_run_id` missing).

- [ ] **Step 3: Implement `TabRecord.run_id`, `canonical_tracks_run_id`, and `WorkspaceState` validation & lookup helpers**

Update `TabRecord` in `crates/rv-core/src/dock_tree.rs` (`#[serde(rename_all = "camelCase")]` serializes `run_id` as `"runId"`), add `canonical_tracks_run_id` in `crates/rv-core/src/id_set.rs` (re-exported via `pub use id_set::*;` in `lib.rs`), add `EmptyRunId` / `DuplicateRunId` checks and `find_tab_by_run_id` / `has_run_id` in `crates/rv-core/src/workspace.rs`, and update existing `TabRecord` test fixtures in `crates/rv-core` and `crates/rv-app`.

- [ ] **Step 4: Run `rv-core` and `rv-app` tests and Clippy**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core -p rv-app && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-core -p rv-app --all-targets -- -D warnings`
Expected: PASS with zero warnings.

- [ ] **Step 5: Commit Task 1**

```bash
git add crates/rv-core/src/dock_tree.rs crates/rv-core/src/dock_tree/tests.rs crates/rv-core/src/id_set.rs crates/rv-core/src/workspace.rs crates/rv-app/src/validate.rs crates/rv-app/src/tests/shell.rs
git commit -m "feat(rv-core): add TabRecord.run_id and enforce workspace (plugin, run_id) uniqueness"
```

---

### Task 2: `rv-plugin-api` — Two-Tier `PluginModule` + `PluginEntry` Contract, `LaunchPlan` & `HostServices`

**Files:**
- Modify: `crates/rv-plugin-api/src/manifest.rs`
- Modify: `crates/rv-plugin-api/src/host.rs`
- Modify: `crates/rv-plugin-api/src/lib.rs`
- Modify: `crates/rv-plugin-api/src/tests.rs`

**Interfaces:**
- Consumes: `rv_core::{DockZoneId, TabRecord}` from Task 1.
- Produces (exported from `rv_plugin_api`):
  - `pub trait PluginModule: 'static { fn id(&self) -> &'static str; fn name_key(&self) -> &'static str; fn entries(&self) -> &[Rc<dyn PluginEntry>]; fn settings_pages(&self) -> &[SettingsPageContribution]; fn settings_page(&self, page_id: &str, host: PluginHost, window: &mut Window, cx: &mut App) -> Option<AnyView>; fn settings_search_entries(&self, host: &PluginHost, views: &[(&'static str, AnyView)], cx: &App) -> Vec<SettingsSearchContribution>; }`
  - `pub struct SimplePluginModule` with `pub fn new(id: &'static str, name_key: &'static str, entries: Vec<Rc<dyn PluginEntry>>) -> Rc<dyn PluginModule>` (implements `Debug` and `PluginModule`).
  - `pub trait PluginEntry: 'static` with `manifest(&self) -> &EntryManifest`, `create_view`, `plan_default`, `plan_command`, `on_reopen`, `has_unsaved_changes`, `reconcile_replaced_tab`, and `tab_subject_changed` (defaulting to `previous.run_id != current.run_id`).
  - `pub enum SelectionScope { Any, SingleOnly, SingleOrMulti, MultiOnly }` with `pub const fn matches(self, selection_len: usize) -> bool`
  - `pub struct EntryManifest { pub id: &'static str, pub module_id: &'static str, pub name_key: &'static str, pub icon: IconName, pub category: PluginCategory, pub selection: SelectionScope, pub launcher: Option<LauncherContribution>, pub default_zone: DockZoneId, pub min_size: Size<Pixels>, pub menu_items: Vec<MenuContribution>, pub commands: Vec<CommandContribution> }`
  - `pub struct LauncherContribution { pub run_id: &'static str, pub command_label_key: &'static str, pub keywords: &'static [&'static str] }`
  - `pub struct CommandContribution { pub id: &'static str, pub label_key: &'static str, pub keywords: &'static [&'static str], pub shortcuts: &'static [Shortcut], pub native_menu: Option<NativeMenuSlot>, pub selection: SelectionScope, pub hidden: bool }`
  - `pub struct LaunchPlan { pub run_id: String, pub state: serde_json::Value, pub title: Option<String>, pub zone: Option<DockZoneId> }`
  - `pub enum ReopenAction { Focus, Stay }`
  - `HostServices`: removes `tabs_of`, `open_tab`, `focus_tab`; adds `has_running_tab(&self, entry_id: &str, run_id: &str, cx: &App) -> bool`, `rebind_tab_run_id(&self, tab_id: &str, new_run_id: String, cx: &mut App) -> bool`, `launch_default(&self, entry_id: &'static str, cx: &mut App)`.
  - `PluginHost`: removes `find_tab`; adds `run_id(&self, cx: &App) -> Option<String>`, `set_title(&self, title: Option<String>, cx: &mut App)`, `rebind_run_id(&self, new_run_id: impl Into<String>, cx: &mut App) -> bool`.

- [ ] **Step 1: Write failing unit tests in `crates/rv-plugin-api/src/tests.rs` for `SimplePluginModule`, `PluginEntry` defaults (`plan_default`, `tab_subject_changed`), and `PluginHost::{run_id, set_title, rebind_run_id}`**

Update `crates/rv-plugin-api/src/tests.rs`'s fake `HostServices` harness and add tests asserting:
1. `SimplePluginModule::new("demo", "demo.name", vec![entry])` exposes `id() == "demo"`, `name_key() == "demo.name"`, 1 entry, and empty `settings_pages()`.
2. `PluginEntry::plan_default` returns `None` when `manifest.launcher` is `None`, and `Some(LaunchPlan { run_id: "live".into(), state: Value::Null, title: None, zone: None })` when `launcher.run_id == "live"`.
3. `PluginEntry::tab_subject_changed` compares `previous.run_id != current.run_id` without decoding `state`.
4. `PluginHost::run_id`, `set_title`, and `rebind_run_id` delegate through `HostServices` for the bound `tab_id` and no-op / return `false` when `tab_id` is `None`.
5. `SelectionScope::matches` verifies `Any` (`0, 1, 2 -> true`), `SingleOnly` (`1 -> true`, `0, 2 -> false`), `SingleOrMulti` (`0 -> false`, `1, 2 -> true`), and `MultiOnly` (`0, 1 -> false`, `2, 5 -> true`).

- [ ] **Step 2: Run `rv-plugin-api` tests to verify failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-api`
Expected: FAIL (`SimplePluginModule`, `PluginEntry`, `EntryManifest`, `LaunchPlan` undefined).

- [ ] **Step 3: Implement the two-tier API in `crates/rv-plugin-api/src/{manifest.rs, host.rs, lib.rs}`**

Delete `Plugin`, `PluginManifest`, `NewTab`, `HostServices::{tabs_of, open_tab, focus_tab}`, and `PluginHost::find_tab`; implement all types and traits listed in **Interfaces** above with `#[derive(Debug)]` on every public struct/enum.

- [ ] **Step 4: Run `rv-plugin-api` tests and Clippy**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-api && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-api --all-targets -- -D warnings`
Expected: PASS with zero warnings.

- [ ] **Step 5: Commit Task 2**

```bash
git add crates/rv-plugin-api/src/lib.rs crates/rv-plugin-api/src/manifest.rs crates/rv-plugin-api/src/host.rs crates/rv-plugin-api/src/tests.rs
git commit -m "feat(rv-plugin-api): replace single Plugin trait with PluginModule, PluginEntry, and LaunchPlan"
```

---

### Task 3: Single-Entry Built-In Plugins Migration (`peak-meter`, `spectrum`, `oscilloscope`, `transcode`, `properties`)

**Files:**
- Modify: `crates/plugins/peak-meter/src/lib.rs`
- Modify: `crates/plugins/spectrum/src/lib.rs`
- Modify: `crates/plugins/oscilloscope/src/lib.rs`
- Modify: `crates/plugins/transcode/src/lib.rs`
- Modify: `crates/plugins/properties/src/lib.rs`

**Interfaces:**
- Consumes: `rv_core::canonical_tracks_run_id` (Task 1); `PluginModule`, `SimplePluginModule`, `PluginEntry`, `EntryManifest`, `LauncherContribution`, `LaunchPlan`, `ReopenAction` (Task 2).
- Produces:
  - `rv_plugin_peak_meter::module() -> Rc<dyn PluginModule>` (module & entry ID `"peak-meter"`, `launcher: Some(run_id: "live")`, `plan_default` state `encode_state(&PeakMeterState::default())`).
  - `rv_plugin_spectrum::module() -> Rc<dyn PluginModule>` (module & entry ID `"spectrum"`, `launcher: Some(run_id: "live")`, `plan_default` state `encode_state(&SpectrumState::default())`).
  - `rv_plugin_oscilloscope::module() -> Rc<dyn PluginModule>` (module & entry ID `"oscilloscope"`, `launcher: Some(run_id: "live")`, `plan_default` state `encode_state(&OscilloscopeState::default())`).
  - `rv_plugin_transcode::module() -> Rc<dyn PluginModule>` (module & entry ID `"transcode"`, `selection: SelectionScope::SingleOrMulti`, `launcher: Some(run_id: "queue")` opening empty `TranscodeTabState::default()`, plus `CommandContribution { id: "add", shortcuts: &[Cmd+T / Ctrl+T], native_menu: Some(NativeMenuSlot::Edit), selection: SelectionScope::Any, hidden: false }` and `on_reopen` returning `ReopenAction::Stay` on running-job or worklist conflict).
  - `rv_plugin_properties::module() -> Rc<dyn PluginModule>` (module & entry ID `"properties"`, `selection: SelectionScope::SingleOrMulti`, `launcher: None`, `plan_command("view" | "edit")` using `canonical_tracks_run_id(&invocation.track_ids)`, `on_reopen` switching `PropertiesTabState.mode` unless switching `Edit → View` while dirty or write-pending).

- [ ] **Step 1: Write failing unit tests in each of the 5 crates**

Update/add `#[cfg(test)] mod tests` in `peak-meter/src/lib.rs`, `spectrum/src/lib.rs`, `oscilloscope/src/lib.rs`, `transcode/src/lib.rs`, and `properties/src/lib.rs` (or `properties/src/tests.rs`):
- Assert `peak-meter`, `spectrum`, `oscilloscope` each register 1 entry with `selection == SelectionScope::Any`, `launcher.as_ref().unwrap().run_id == "live"`, `commands.is_empty()`, and `menu_items.is_empty()`.
- In `transcode`: assert `manifest.selection == SelectionScope::SingleOrMulti`, `launcher.run_id == "queue"`, and `commands[0]` (`id == "add"`, `selection == SelectionScope::Any`, `native_menu == Some(NativeMenuSlot::Edit)`) has `Cmd+T`/`Ctrl+T`.
- In `properties`: assert `manifest.selection == SelectionScope::SingleOrMulti`, `launcher.is_none()`, `canonical_tracks_run_id(&[9, 3, 9]) == Some("tracks:3,9".into())`, and default `tab_subject_changed` compares `run_id` directly.

- [ ] **Step 2: Run the 5 plugin crates' unit tests to verify failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-peak-meter -p rv-plugin-spectrum -p rv-plugin-oscilloscope -p rv-plugin-transcode -p rv-plugin-properties`
Expected: FAIL to compile against Task 2's `rv-plugin-api`.

- [ ] **Step 3: Implement `pub fn module() -> Rc<dyn PluginModule>` and `PluginEntry` for all 5 crates**

Delete `pub fn plugin()` in all 5 crates and implement `pub fn module() -> Rc<dyn PluginModule>` following Spec §5.4 items 4, 5, and 6. Delete `Properties::tab_subject_changed` so it uses `PluginEntry`'s `O(1)` `run_id` default.

- [ ] **Step 4: Run unit tests and Clippy across the 5 crates**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-peak-meter -p rv-plugin-spectrum -p rv-plugin-oscilloscope -p rv-plugin-transcode -p rv-plugin-properties && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-peak-meter -p rv-plugin-spectrum -p rv-plugin-oscilloscope -p rv-plugin-transcode -p rv-plugin-properties --all-targets -- -D warnings`
Expected: PASS with zero warnings.

- [ ] **Step 5: Commit Task 3**

```bash
git add crates/plugins/peak-meter/src/lib.rs crates/plugins/spectrum/src/lib.rs crates/plugins/oscilloscope/src/lib.rs crates/plugins/transcode/src/lib.rs crates/plugins/properties/src/lib.rs crates/plugins/properties/src/tests.rs
git commit -m "feat(plugins): migrate analyzer singletons, transcode queue, and properties to PluginModule"
```

---

### Task 4: Dual-Entry Split for `cover-viewer` and `spectrogram` + 10-Locale Message Catalogs

**Files:**
- Modify: `crates/plugins/cover-viewer/messages/coverViewer.{en-US,zh-Hans,zh-Hant-HK,zh-Hant-TW,ja,ko,ar,es,fr,ru}.json`
- Modify: `crates/plugins/cover-viewer/src/{lib.rs, view.rs}`
- Modify: `crates/plugins/spectrogram/messages/spectrogram.{en-US,zh-Hans,zh-Hant-HK,zh-Hant-TW,ja,ko,ar,es,fr,ru}.json`
- Modify: `crates/plugins/spectrogram/src/{lib.rs, state.rs, view.rs, view/render_view.rs}`

**Interfaces:**
- Consumes: `canonical_tracks_run_id` (Task 1); `SimplePluginModule`, `PluginEntry`, `EntryManifest`, `SelectionScope`, `LauncherContribution`, `LaunchPlan` (Task 2).
- Produces:
  - `rv_plugin_cover_viewer::module() -> Rc<dyn PluginModule>` (`id = "cover-viewer"`, `name_key = "coverViewer.name"`), registering:
    1. `LIVE_ENTRY_ID = "cover-viewer.live"` (`name_key = "coverViewer.live.name"`, `selection: SelectionScope::Any`, `launcher: Some(run_id: "live")`, `LiveCoverState { zoom: f32, pan: (f32, f32) }`).
    2. `TRACK_ENTRY_ID = "cover-viewer.track"` (`name_key = "coverViewer.track.name"`, `selection: SelectionScope::SingleOrMulti`, `launcher: None`, `menu_items: [view]` with `enabled: |ctx| ctx.track_ids.len() > 1 || ctx.row_has_cover`, `commands: [view (SelectionScope::SingleOrMulti)]`, `TrackCoverState { track_ids: Vec<i64>, zoom: f32, pan: (f32, f32) }`, `run_id` via `canonical_tracks_run_id`; renders single zoomable cover for 1 track and `gallery.rs` grid for `>= 2` tracks).
  - `rv_plugin_spectrogram::module() -> Rc<dyn PluginModule>` (`id = "spectrogram"`, `name_key = "spectrogram.name"`), registering:
    1. `LIVE_ID = "spectrogram.live"` (`name_key = "spectrogram.live.name"`, `selection: SelectionScope::Any`, `launcher: Some(run_id: "live")`, `LiveSpectrogramState { config: SpectrogramConfig }`).
    2. `TRACK_ID = "spectrogram.track"` (`name_key = "spectrogram.track.name"`, `selection: SelectionScope::SingleOrMulti`, `launcher: None`, `menu_items: [inspect]`, `commands: [inspect (SelectionScope::SingleOrMulti)]`, `TrackSpectrogramState { track_ids: Vec<i64>, config: SpectrogramConfig }`, truncating to `MAX_COMPARE_TRACKS` before `canonical_tracks_run_id`; renders single-track spectrogram for 1 track and multi-track comparison for `>= 2` tracks).

- [ ] **Step 1: Add 10-locale keys and write failing unit tests in `rv-plugin-cover-viewer` and `rv-plugin-spectrogram`**

Add `"coverViewer.live.name"` (e.g. `"Live Cover"` / `"实时封面"`) and `"coverViewer.track.name"` (e.g. `"Cover Viewer"` / `"封面查看"`) to all 10 `coverViewer.*.json` files, and `"spectrogram.live.name"` (e.g. `"Live Spectrogram"` / `"实时声谱图"`) and `"spectrogram.track.name"` (e.g. `"Spectrogram Viewer"` / `"声谱查看"`) to all 10 `spectrogram.*.json` files.
Write unit tests in `cover-viewer/src/lib.rs` and `spectrogram/src/lib.rs` verifying:
- Each module exports exact 2 entries (`*.live` with `SelectionScope::Any`, `launcher.run_id == "live"`, empty `menu_items`; `*.track` with `SelectionScope::SingleOrMulti`, `launcher == None`, and row context menu item).
- `cover-viewer.track` menu item `enabled` checks `row_has_cover` for single-select (`len == 1`) and is enabled for multi-select (`len >= 2`).
- State types have no `follow: bool` field; `[9, 3, 9]` and `[3, 9]` produce identical `"tracks:3,9"` `run_id`s.

- [ ] **Step 2: Run tests to verify failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n -p rv-plugin-cover-viewer -p rv-plugin-spectrogram`
Expected: FAIL to compile (`cover-viewer` and `spectrogram` still use retired `Plugin` API and `follow: bool` state).

- [ ] **Step 3: Split `cover-viewer` and `spectrogram` into `*.live` and `*.track` entries without `follow: bool`**

Replace `CoverViewerState { follow, .. }` and `SpectrogramTabState { follow, .. }` with explicit subject variants/structs (`LiveCoverState` / `TrackCoverState`, `LiveSpectrogramState` / `TrackSpectrogramState`, keeping internal subject enum in shared render/decode view helpers so zero `follow: bool` boolean soup remains, single-file and multi-file displays both work unchanged, and every file stays `<= 1200` non-test lines). Update `test_support` exports accordingly.

- [ ] **Step 4: Run `rv-i18n`, `cover-viewer`, `spectrogram` tests, Clippy, and `xtask` guardrails**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n -p rv-plugin-cover-viewer -p rv-plugin-spectrogram && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-cover-viewer -p rv-plugin-spectrogram --all-targets -- -D warnings && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo run -q -p xtask -- guardrails`
Expected: PASS (including Rule 3 line-count cap and Rule 4 10-locale parity).

- [ ] **Step 5: Commit Task 4**

```bash
git add crates/plugins/cover-viewer/ crates/plugins/spectrogram/ crates/rv-i18n/tests/catalog_snapshot.rs
git commit -m "feat(cover-viewer,spectrogram): split live singleton and track-set entries"
```
*(Note: only stage `crates/rv-i18n/tests/catalog_snapshot.rs` if `rv-i18n` snapshot tests track plugin key counts; check `cargo test -p rv-i18n` output in Step 4.)*

---

### Task 5: Dual-Entry Split for `rv-plugin-lyrics` (`"lyrics.live"` + `"lyrics.track"`) + 10-Locale Catalogs

**Files:**
- Modify: `crates/plugins/lyrics/messages/lyrics.{en-US,zh-Hans,zh-Hant-HK,zh-Hant-TW,ja,ko,ar,es,fr,ru}.json`
- Create: `crates/plugins/lyrics/src/live_view.rs`
- Modify: `crates/plugins/lyrics/src/{lib.rs, state.rs, view.rs, view/render.rs, view/settings.rs, viewer.rs}`

**Interfaces:**
- Consumes: `PluginModule`, `PluginEntry`, `EntryManifest`, `LauncherContribution`, `LaunchPlan`, `ReopenAction` (Task 2).
- Produces:
  - `rv_plugin_lyrics::module() -> Rc<dyn PluginModule>` (`id = "lyrics"`, `name_key = "lyrics.name"`, `settings_pages = [LYRICS_SETTINGS_PAGE_ID]`), registering:
    1. `LYRICS_LIVE_ENTRY = "lyrics.live"` (`name_key = "lyrics.live.name"`, `selection: SelectionScope::Any`, `launcher: Some(LauncherContribution { run_id: "live", command_label_key: "lyrics.live.open", keywords: &["lyrics", "lrc", "live", "sync"] })`, `menu_items: []`, `commands: []`), constructing `LiveLyricsView`.
    2. `LYRICS_TRACK_ENTRY = "lyrics.track"` (`name_key = "lyrics.track.name"`, `selection: SelectionScope::SingleOnly`, `launcher: None`, `menu_items: [view, edit]`, `commands: [view ("lyrics.menu.view", SelectionScope::SingleOnly), edit ("lyrics.menu.edit", SelectionScope::SingleOnly)]`), `plan_command` returning `run_id = format!("track:{track_id}")`, `on_reopen` switching `LyricsMode::{View, Edit}` only when `!has_unsaved_changes(existing, cx)`, constructing `TrackLyricsView` (re-exported as `LyricsView` or alongside `LiveLyricsView` in `test_support`).
  - `LiveLyricsTabState { pub config: LyricsConfig }` and `TrackLyricsTabState { pub track_id: i64, pub mode: LyricsMode, pub config: LyricsConfig }` (deleting `follow: bool` and `editing_track_id`).

- [ ] **Step 1: Add 10-locale keys and write failing unit tests in `crates/plugins/lyrics/src/`**

Add `"lyrics.live.name"` (`"Live Lyrics"` / `"实时歌词"`), `"lyrics.live.open"` (`"Open Live Lyrics"` / `"打开实时歌词"`), `"lyrics.live.noLyricsDesc"` (live empty-state hint without `.lrc` import promise), and `"lyrics.track.name"` (`"Lyrics Viewer & Editor"` / `"歌词查看/编辑"`) across all 10 `lyrics.*.json` files.
Write unit tests in `crates/plugins/lyrics/src/lib.rs` (or `state.rs`) asserting:
1. `module()` has `id() == "lyrics"`, 1 settings page (`"lyrics"`), and 2 entries (`"lyrics.live"` with `launcher.run_id == "live"`, `"lyrics.track"` with `launcher == None`).
2. `"lyrics.track"`'s `plan_command("view", track 42)` and `plan_command("edit", track 42)` both produce `run_id == "track:42"` (never opening two separate tabs for View vs Edit of the same song).
3. `"lyrics.track"`'s `on_reopen` switches `View → Edit` and `Edit → View` when clean, but refuses `Edit → View` overwrite when `state::is_tab_dirty(&existing.id, cx)` is `true` (Review Focus #4).

- [ ] **Step 2: Run `rv-i18n` and `rv-plugin-lyrics` tests to verify failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n -p rv-plugin-lyrics`
Expected: FAIL to compile (`LiveLyricsView`, `LYRICS_LIVE_ENTRY`, `LYRICS_TRACK_ENTRY` missing).

- [ ] **Step 3: Implement `LiveLyricsView` (`src/live_view.rs`), pure single-track `TrackLyricsView` (`src/view.rs`), and two-entry `LyricsModule` (`src/lib.rs`)**

- `LiveLyricsView` holds no `draft`, `textarea`, `saving`, or `editing_track_id`; renders `viewer.rs` with `on_import: None` (so `viewer::empty_no_lyrics` hides `lyrics-empty-import` and renders `lyrics.live.noLyricsDesc`), while clicking `lyrics-edit-toggle` or `lyrics-empty-edit` with `active_track_id = Some(id)` calls `host.services().run_plugin_command(LYRICS_TRACK_ENTRY, "edit", Invocation { track_ids: vec![id], worklist_id: host.services().active_worklist_id(cx), arg: None }, cx)`.
- `TrackLyricsView` binds permanently to `state.track_id: i64`, listens to `HostEvent::TabStateChanged` so `on_reopen` mode switches (`View ↔ Edit`) apply live on an already-mounted view, and calls `host.set_title` if `TabRecord.title` was absent when track metadata loads.

- [ ] **Step 4: Run `rv-i18n` and `rv-plugin-lyrics` tests, Clippy, and `xtask` guardrails**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n -p rv-plugin-lyrics && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-lyrics --all-targets -- -D warnings && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo run -q -p xtask -- guardrails`
Expected: PASS with zero warnings and all files well under 1200 lines.

- [ ] **Step 5: Commit Task 5**

```bash
git add crates/plugins/lyrics/
git commit -m "feat(lyrics): split LiveLyricsView singleton and per-track TrackLyricsView entries"
```

---

### Task 6: `rv-plugin-chat` — `1 Session = 1 Tab`, In-Place `"new"` → `"session:{id}"` Promotion & Dynamic Session Titles

**Files:**
- Modify: `crates/plugins/chat/src/lib.rs`
- Modify: `crates/plugins/chat/src/tab_state.rs`
- Modify: `crates/plugins/chat/src/loading.rs`
- Modify: `crates/plugins/chat/src/conversations.rs`
- Modify: `crates/plugins/chat/src/runs.rs`
- Modify: `crates/plugins/chat/src/stream_events.rs`
- Modify: `crates/plugins/chat/src/view.rs`
- Modify: `crates/plugins/chat/src/view_model.rs`
- Modify: `crates/plugins/chat/src/test_support.rs`

**Interfaces:**
- Consumes: `PluginModule`, `PluginEntry`, `EntryManifest`, `LauncherContribution`, `CommandContribution` (`hidden: true`), `LaunchPlan`, `PluginHost::{run_id, set_title, rebind_run_id}`, `HostServices::{has_running_tab, launch_default, run_plugin_command, close_tab}` (Task 2).
- Produces:
  - `rv_plugin_chat::module() -> Rc<dyn PluginModule>` (`id = "chat"`, `name_key = "agent.name"`, `settings_pages = ["providers", "skills", "mcp"]`), registering 1 entry `"chat"`:
    - `launcher: Some(LauncherContribution { run_id: "new", command_label_key: "shell.dock.newChat", keywords: &["new AI session", "conversation"] })`
    - `commands: vec![CommandContribution { id: "open-session", label_key: "shell.dock.newChat", keywords: &[], shortcuts: &[], native_menu: None, selection: SelectionScope::Any, hidden: true }]`
    - `plan_command("open-session")`: parses positive `id: i64` from `invocation.arg`, returns `LaunchPlan { run_id: format!("session:{id}"), state: encode_state(&ChatTabState { conversation_id: Some(id), ..Default::default() }), title: None, zone: None }`.
    - `tab_subject_changed`: returns `false` when `previous.run_id == "new"` and `current.run_id.starts_with("session:")`, else `previous.run_id != current.run_id`.
  - Helper `pub fn session_run_id(conversation_id: i64) -> String` (`format!("session:{conversation_id}")`, exported in `test_support` too).

- [ ] **Step 1: Write failing unit tests in `crates/plugins/chat/src/` for `"open-session"` plan parsing, `tab_subject_changed` promotion exemption, and session `run_id` formatting**

Add unit tests in `crates/plugins/chat/src/tab_state.rs` (or `lib.rs`):
1. `module()` exposes `id() == "chat"`, 3 settings pages, entry `"chat"` with `launcher.run_id == "new"` and hidden `"open-session"` command.
2. `plan_command("open-session")` rejects `None`, `""`, `"0"`, `"-3"`, `"abc"`, and returns `run_id == "session:42"` with `ChatTabState.conversation_id == Some(42)` for `arg = Some("42")`.
3. `tab_subject_changed` returns `false` for `"new"` → `"session:42"` and `"session:42"` → `"session:42"`, and `true` for `"session:42"` → `"session:99"` or `"session:42"` → `"new"`.

- [ ] **Step 2: Run `rv-plugin-chat` unit tests to verify failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-chat`
Expected: FAIL to compile (`Chat` still implements retired `Plugin` trait).

- [ ] **Step 3: Implement `ChatModule`, `ChatEntry`, single-session `ChatView`, in-place `"new"` → `"session:{id}"` promotion, and dynamic session tab titles**

Follow Spec §5.4 item 7:
- Remove `background_conversations: HashMap<Option<i64>, ConversationView>` from `ChatView` (`lib.rs`, `view.rs`, `conversations.rs`, `runs.rs`, `stream_events.rs`).
- On `StreamNote::ConversationCreated(summary)` (`stream_events.rs` / `runs.rs`): set `self.chat.conversation_id = Some(summary.id)`, call `self.host.rebind_run_id(session_run_id(summary.id), cx)`, set `self.tab_title` from `summary.title` (falling back to localized `"agent.tab.defaultTitle"`), and persist via `write_chat(cx)`.
- In `reload_conversations` (`loading.rs`) and `commit_rename` (`conversations.rs`): whenever `self.chat.conversation_id == Some(id)` and the loaded/renamed conversation title differs from `self.tab_title`, update `self.tab_title` and sync `TabRecord.title` via `self.host.set_title(Some(resolved), cx)`. Blank `"new"` tabs (`conversation_id == None`) keep `TabRecord.title == None`.
- In `select_conversation(id)` (`conversations.rs`):
  1. Close `history_open`; if `self.chat.conversation_id == Some(id)` or `self.busy_action`, return.
  2. Let `target = session_run_id(id)`. If `self.host.services().has_running_tab(CHAT_PLUGIN, &target, cx)`, dispatch `run_plugin_command(CHAT_PLUGIN, "open-session", Invocation { track_ids: vec![], worklist_id: None, arg: Some(id.to_string().into()) }, cx)` and return (Review Focus #1).
  3. If `self.host.run_id(cx).as_deref() == Some("new")` and `!self.is_streaming()` and `self.host.rebind_run_id(target, cx)`: bind `self.chat.conversation_id = Some(id)` in place, sync title/provider/model, persist `write_chat(cx)`, and `reload_messages(false, cx)`.
  4. Otherwise dispatch `"open-session"` for `id` so a sibling tab opens and takes focus without overwriting `self`.
- In `new_chat` (`conversations.rs`): close popovers and call `self.host.services().launch_default(CHAT_PLUGIN, cx)`.
- In `delete_active` (`conversations.rs`): upon `Ok(_)` from `agent_conversation_delete`, if `let Some(tab_id) = self.tab_id.clone()`, call `self.host.services().close_tab(&tab_id, cx)`.

- [ ] **Step 4: Run `rv-plugin-chat` tests and Clippy**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-chat && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-chat --all-targets -- -D warnings`
Expected: PASS with zero warnings.

- [ ] **Step 5: Commit Task 6**

```bash
git add crates/plugins/chat/src/
git commit -m "feat(chat): bind one session per tab with in-place run_id promotion and dynamic titles"
```

---

### Task 7: `rv-ui` Two-Tier `PluginRegistry`, Launch/Rebind Orchestration, Dynamic `+` Menu Filtering & Playground

**Files:**
- Modify: `crates/rv-ui/src/plugins/mod.rs`
- Modify: `crates/rv-ui/src/plugins/host.rs`
- Modify: `crates/rv-ui/src/plugins/tests.rs`
- Modify: `crates/rv-ui/src/state.rs`
- Modify: `crates/rv-ui/src/state/docks.rs`
- Modify: `crates/rv-ui/src/state/tab_lifecycle.rs`
- Modify: `crates/rv-ui/src/state/modal_stack.rs`
- Modify: `crates/rv-ui/src/dock/group_view.rs`
- Modify: `crates/rv-ui/src/dock/group_view/context_menu.rs`
- Modify: `crates/rv-ui/src/dock/tests.rs`
- Modify: `crates/rv-ui/src/actions.rs`
- Modify: `crates/rv-ui/src/menu.rs`
- Modify: `crates/rv-ui/src/layout/command_center.rs`
- Modify: `crates/rv-ui/src/settings/{mod.rs, plugin_pages.rs, search_results.rs, sidebar.rs}`
- Modify: `crates/rv-ui/src/{test_support.rs, tests.rs}`
- Modify: `crates/rv-ui/examples/playground.rs`

**Interfaces:**
- Consumes: Tasks 1–6 (`WorkspaceState::{find_tab_by_run_id, has_run_id}`, `PluginModule`, `PluginEntry`, all 9 `rv_plugin_*::module()`).
- Produces:
  - `PluginRegistry::install(cx: &mut App, modules: Vec<Rc<dyn PluginModule>>)`
  - `PluginRegistry::{entry, module, module_of_entry, settings_modules, all_launchers, available_launchers, menu_items, commands, has_unsaved_changes}`
  - `WorkbenchState::launch_default_entry(&mut self, entry_id: &str, origin_group: Option<String>, cx: &mut Context<Self>)` and `WorkbenchState::launch_default_entry_in_dock(&mut self, entry_id: &str, zone: DockZoneId, cx: &mut Context<Self>)`
  - `WorkbenchState::rebind_tab_run_id(&mut self, tab_id: &str, new_run_id: String, cx: &mut Context<Self>) -> bool`
  - `WorkbenchState::open_plugin_tab(&mut self, entry_id: &str, run_id: impl Into<String>, zone: DockZoneId, title: Option<String>, state: Value, cx: &mut Context<Self>) -> String` (collision-checked: focuses and returns existing `tab.id` if `(entry_id, run_id)` already exists).
  - `test_support::open_pane` updated for the new entry IDs / default `run_id`s.

- [ ] **Step 1: Write failing `rv-ui` unit tests in `crates/rv-ui/src/plugins/tests.rs` and `crates/rv-ui/src/dock/tests.rs`**

Add unit/window tests in `crates/rv-ui/src/plugins/tests.rs` and `crates/rv-ui/src/dock/tests.rs` covering:
1. Two-tier `ProbeModule` registering 2 entries (`"probe.live"` with `launcher.run_id = "live"` and `"probe.item"` parameterized) sharing 1 settings page `"probe-settings"`: right-clicking tabs of BOTH entries resolves `SettingsTab::Plugin { plugin: "probe", page: "probe-settings" }`, while Settings sidebar lists `"probe"` only once.
2. `available_launchers` hides `"lyrics.live"` once opened (including when popped out into `workspace.popouts` — Review Focus #2) and restores it immediately on tab/popout close, while `View → Plugins` and Command Center still list `"lyrics.live"` and focus the existing docked/popped-out tab.
3. When all 8 launchers (`lyrics.live`, `cover-viewer.live`, `spectrogram.live`, `peak-meter`, `spectrum`, `oscilloscope`, `transcode`, and `chat`'s `"new"`) are open, the Dock Group `+` button (`dock-group-{id}-add` / `dock-{zone}-add`) reports `disabled() == Some(true)` and Empty Left Dock renders zero launcher buttons; calling `rebind_tab_run_id(&chat_tab, "session:1".into(), cx)` immediately re-enables `+` with only `"chat"` available (Review Focus #3).
4. `rebind_tab_run_id` returns `false` and leaves `WorkspaceState` valid & unchanged when given `""` or a `run_id` already owned by another tab of the same entry, and returns `true` (keeping `tab.id` and mounted `AnyView` entity pointer identical!) when promoting `"new"` → `"session:1"` (Review Focus #1).
5. `PluginRegistry::menu_items(&ctx)` filters by `EntryManifest.selection.matches(ctx.track_ids.len())`: single-select right-click (`len == 1`) includes `SingleOnly` (`lyrics.track`) and `SingleOrMulti` (`cover-viewer.track`, `spectrogram.track`, `properties`, `transcode`), while multi-select right-click (`len >= 2`) omits `SingleOnly` (`lyrics.track`) completely and keeps only `SingleOrMulti` / `MultiOnly` entries (Review Focus #5). Command Center disables commands whenever `!command.selection.matches(selected_len)`.

- [ ] **Step 2: Run `rv-ui --lib` tests to verify failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib plugins::tests`
Expected: FAIL to compile (`rv-ui` still references deleted `Plugin` / `builtin_plugins` / 4-arg `open_plugin_tab`).

- [ ] **Step 3: Implement `PluginRegistry`, `WorkbenchHost`, unified launch & rebind orchestration, Dock `+` / Empty Dock / `"Open Panel >"` filtering, Settings module wiring, and `playground.rs`**

- `crates/rv-ui/src/plugins/mod.rs` & `host.rs`: index modules and entries (panicking at startup if two modules or two entries collide on `id` or `entry.manifest().module_id != module.id()`); implement `has_running_tab`, `rebind_tab_run_id`, `launch_default`, `run_plugin_command`.
- `crates/rv-ui/src/state/docks.rs`: implement unified `execute_entry_launch` (`plan_default` / `plan_command` → `find_tab_by_run_id` → `on_reopen` + `ReopenAction::{Focus, Stay}` or `insert_tab`), `rebind_tab_run_id`, updated `sanitize_workspace` (requiring known `entry_id`, non-empty `run_id`, deduplicating `(plugin, run_id)`, seeding default `"chat"` with `run_id = "new"`), and `localized_tab_title` via `registry.entry(&tab.plugin)`.
- `crates/rv-ui/src/dock/group_view.rs` & `group_view/context_menu.rs`: feed `add_menu`, `empty_dock`, and `open_panel_menu` from `registry.available_launchers(state.read(cx).workspace())`; disable `+` button and `"Open Panel"` row when `available_launchers` is empty; resolve tab context menu `"Plugin Settings..."` via `registry.module_of_entry(&tab.plugin)`.
- `crates/rv-ui/src/{actions.rs, menu.rs}` & `layout/command_center.rs`: `OpenPlugin { plugin: entry_id }` calls `launch_default_entry`; `View → Plugins` and Command Center include all `all_launchers()` plus all `!command.hidden` `CommandContribution`s (with `row.disabled = !command.selection.matches(state.selected_track_ids().len())`); `PluginRegistry::menu_items(ctx)` filters row context menu contributions by `entry.manifest().selection.matches(ctx.track_ids.len())`; Settings entries in `command_center.rs` and `src/settings/*` iterate `registry.settings_modules()` using `module.name_key()` and `module.id()`.
- Update `src/dock/tests.rs`, `src/tests.rs`, `src/test_support.rs`, and `examples/playground.rs` to pass valid entry IDs (`"lyrics.live"`, `"lyrics.track"`, `"cover-viewer.live"`, `"cover-viewer.track"`, `"spectrogram.live"`, `"spectrogram.track"`, etc.) and distinct `run_id`s.

- [ ] **Step 4: Run `rv-ui` library tests, `playground` check, Clippy, and `xtask` guardrails**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo check -p rv-ui --example playground --features devtools,test-support && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-ui --lib --examples -- -D warnings && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo run -q -p xtask -- guardrails`
Expected: PASS with zero warnings.

- [ ] **Step 5: Commit Task 7**

```bash
git add crates/rv-ui/src/ crates/rv-ui/examples/playground.rs
git commit -m "feat(rv-ui): wire two-tier PluginRegistry, run_id launch/rebind pipeline, and dynamic + menu filtering"
```

---

### Task 8: `rv-ui` Plugin Integration Tests (`tests/plugins/*.rs`), Offscreen GPU Rendering Probes & Full Gate

**Files:**
- Modify: `crates/rv-ui/tests/plugins/chat.rs`
- Modify: `crates/rv-ui/tests/plugins/chat_scroller.rs`
- Modify: `crates/rv-ui/tests/plugins/chat_settings.rs`
- Modify: `crates/rv-ui/tests/plugins/cover_viewer.rs`
- Modify: `crates/rv-ui/tests/plugins/lyrics.rs`
- Modify: `crates/rv-ui/tests/plugins/oscilloscope.rs`
- Modify: `crates/rv-ui/tests/plugins/peak_meter.rs`
- Modify: `crates/rv-ui/tests/plugins/playback.rs`
- Modify: `crates/rv-ui/tests/plugins/properties.rs`
- Modify: `crates/rv-ui/tests/plugins/spectrogram.rs`
- Modify: `crates/rv-ui/tests/plugins/spectrum.rs`
- Modify: `crates/rv-ui/tests/plugins/transcode.rs`
- Modify: `crates/rv-ui/tests/rendering.rs`

**Interfaces:**
- Consumes: Complete two-tier plugin architecture and all 9 migrated built-in plugins from Tasks 1–7.
- Produces: Updated integration & rendering test suites verifying all spec behaviors and all 5 Review Focus edge cases.

- [ ] **Step 1: Update integration tests in `crates/rv-ui/tests/plugins/*.rs` & `rendering.rs` and write new end-to-end regression tests**

Update existing call sites to the split entry IDs (`"lyrics.live"`, `"lyrics.track"`, `"cover-viewer.live"`, `"cover-viewer.track"`, `"spectrogram.live"`, `"spectrogram.track"`) and `open_plugin_tab(..., run_id, ...)`, replace any legacy multi-instance analyzer assertions with singleton + `+`-hiding assertions, and add explicit integration tests for:
1. **`lyrics` dual-entry flow & `SingleOnly` right-click menu filtering (`tests/plugins/lyrics.rs`)**:
   - Opening `"lyrics.live"` hides `dock-menu-lyrics.live` from `+`; `lyrics-empty-import` is absent in `LiveLyricsView`; clicking `lyrics-edit-toggle` while a track plays opens `"lyrics.track"` (`run_id == "track:{id}"`) in `Edit` mode without mutating `"lyrics.live"`.
   - Right-clicking 1 selected track shows `ctx-lyrics.track-view` and `ctx-lyrics.track-edit`; right-clicking 2+ selected tracks omits both items completely (`try_find(...).is_none()`, replacing the legacy disabled-row assertion).
   - Invoking `"view"` then `"edit"` on the same track reuses the single `"track:{id}"` tab and switches to `Edit`; typing an unsaved draft and invoking `"view"` again focuses `"track:{id}"` while keeping `Edit` mode and the dirty draft intact (Review Focus #4).
2. **`cover-viewer`, `spectrogram`, `properties` & `transcode` (`tests/plugins/{cover_viewer,spectrogram,properties,transcode}.rs`)**:
   - `cover-viewer.live` and `spectrogram.live` hide from `+` while running (including when popped out — Review Focus #2).
   - `cover-viewer.track`, `spectrogram.track`, and `properties` (`SelectionScope::SingleOrMulti`) appear in both single-select and multi-select right-click menus, render single-file UI for 1 track and multi-file UI (cover gallery / spectrogram comparison / batch editor) for 2+ tracks, and deduplicate `[b, a, b]` vs `[a, b]` to one tab (Review Focus #5).
   - `transcode` opened via Dock `+` (`launch_default`) starts with an empty queue even when library tracks are selected, while `Cmd+T` (`"add"`) enqueues/appends selected tracks into the singleton `"queue"` tab and stays put with a warn toast on worklist/running conflict.
3. **`chat` `1 Session = 1 Tab` lifecycle (`tests/plugins/chat.rs`)**:
   - Boot opens `"chat"` with `run_id == "new"` (`dock-menu-chat` hidden from `+`); sending first prompt promotes `run_id` in place to `"session:{id}"` (same `tab.id`, zero remount, dynamic tab title matches conversation title, `dock-menu-chat` immediately reappears in `+`).
   - Renaming the conversation updates the dock tab chip's painted text dynamically.
   - Clicking `chat-new-btn` inside `"session:{id}"` opens/focuses `"new"` without clearing `"session:{id}"`.
   - Selecting an already-open session from History focuses its existing tab (Review Focus #1); selecting an unopened session from `"new"` rebinds `"new"` in place; selecting an unopened session from `"session:{a}"` opens a new `"session:{b}"` tab alongside `"session:{a}"`.
   - Confirming session delete closes that session's tab.
4. **Analyzers (`tests/plugins/{peak_meter,spectrum,oscilloscope}.rs`)**:
   - Each opens with `run_id == "live"`, hides from `+` while running, focuses existing tab via `OpenPlugin`, and reappears in `+` on close.

- [ ] **Step 2: Run the plugin integration test suite**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test plugins`
Expected: PASS across all 12 plugin integration modules.

- [ ] **Step 3: Run offscreen GPU rendering probes**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering`
Expected: PASS.

- [ ] **Step 4: Run repository guardrails (`--lint`) and workspace nextest suite**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --lint && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
Expected: PASS (Rules 1–9, `cargo fmt --check`, `actionlint`, every Clippy matrix configuration including `--no-default-features` `gpui-pre` backend, `cargo machete`, and all workspace tests).

- [ ] **Step 5: Commit Task 8**

```bash
git add crates/rv-ui/tests/
git commit -m "test(rv-ui): update plugin and rendering test suites for two-tier entries and run_id lifecycle"
```
