# Two-Tier Plugin Registration, Plugin-Owned Runtime IDs & Session-Bound Tabs Design

- **Date:** 2026-12-07
- **Status:** Approved
- **Scope:** Destructive workspace-wide redesign of `rv-core` tab identity, `rv-plugin-api` registration & launch contracts, `rv-ui` dock/registry orchestration, and all 9 built-in plugins (`crates/plugins/*`).

---

## 1. Intent & Why

Today `reelvox` couples one plugin crate to a single `Plugin` trait object and a single `PluginManifest`, while the workbench host (`rv-ui`) assigns every opened tab a random, opaque `Uuid::new_v4()` with zero knowledge of instance identity. That combination creates four structural problems across the workspace:

1. **Unrelated launch forms are jammed into dual-mode state machines**:
   - `rv-plugin-lyrics`, `rv-plugin-cover-viewer`, and `rv-plugin-spectrogram` each combine a global playback-following live monitor (`follow: true`) and a track/selection-bound inspector/editor (`follow: false`) inside one manifest and one view.
   - In `rv-plugin-lyrics`, clicking Edit inside a live-following tab has to freeze a temporary `editing_track_id` on top of `follow: true`, and invoking "View Lyrics" vs "Edit Lyrics" on the same song opens two separate tabs because deduplication checks `tab.mode == mode`.
2. **Ad-hoc, O(N) JSON-deserializing deduplication in every plugin**:
   - Because the host generates random tab IDs and does not track logical instance identity, each plugin manually calls `PluginHost::find_tab` or `HostServices::tabs_of` inside `run_command`, deserializing every tab's `serde_json::Value` state to search for an existing tab before calling `focus_tab` or `open_tab`.
   - `WorkspaceState::validate()` in `rv-core` cannot reject duplicate singletons or duplicate per-track tabs in persisted or synced workspace documents.
3. **Already-running global singletons clutter Dock `+` launchers**:
   - Real-time playback instruments (`lyrics`, `cover-viewer`, `spectrogram`, `peak-meter`, `spectrum`, `oscilloscope`) and the global `transcode` queue each represent a single global resource, yet Dock `+` menus, empty-dock launcher buttons, and tab `"Open Panel >"` menus continue offering them when already open (and the three audio meters currently spawn duplicate tabs).
4. **AI Chat tabs are decoupled from sessions**:
   - Today `rv-plugin-chat` mutates `conversation_id` inside an arbitrary tab, allowing two tabs to view the exact same session simultaneously or overwriting an active session tab when picking from History or clicking New Conversation.

The target architecture establishes one uniform contract:
- **1 Plugin Module → `1..N` Registered Launch Entries ("启动形态")**, sharing module-level settings pages while separating distinct UI forms (`实时X()` global live followers vs `X查看/编辑(文件)` track-targeted tools — never splitting single-file vs multi-file into separate entries).
- **Declarative Selection Cardinality (`SelectionScope`) at Registration**: every entry and command declares its supported track-selection cardinality (`Any`, `SingleOnly`, `SingleOrMulti`, `MultiOnly`). The host filters the track right-click context menu by `SelectionScope` so single-select right-click and multi-select right-click display distinct, relevant menus (hiding `SingleOnly` plugins like `lyrics.track` on multi-select right-click instead of leaving disabled clutter), while `SingleOrMulti` plugins (`cover-viewer.track`, `spectrogram.track`, `properties`) render their single-file layout for 1 track and multi-file layout for `>= 2` tracks.
- **Plugin-Returned Runtime IDs (`run_id`) with Host-Owned Lifecycle**: every launch produces a plugin-computed `run_id` string (opaque to the host, namespaced by the entry ID). The host enforces global `(entry_id, run_id)` uniqueness across all dock zones and popout windows, automatically hides running no-arg entries from `+` menus, and focuses (plus optionally updates) existing tabs on `run_id` hits.
- **Opt-In Dynamic Tab Titles** provided by the host and used by `chat` (and initial track titles where appropriate), while static entries do nothing and automatically render their localized `name_key`.
- **1 Session = 1 Tab in `rv-plugin-chat`**, binding each tab's `run_id` and dynamic title to its session (`"new"` while blank/unsent, promoted in place to `"session:<id>"` once bound to a conversation).

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- **Destructive clean-break refactor**: Delete single-tier `Plugin` / `PluginManifest::new_tab_command`, `HostServices::{tabs_of, open_tab, focus_tab}`, and `PluginHost::find_tab` outright with zero deprecated aliases or legacy workspace migration shims.
- **Two-tier plugin architecture (`PluginModule` + `PluginEntry`) with declarative `SelectionScope`**:
  - One crate exports one `PluginModule` (owning module-level `settings_pages` so split plugins never duplicate Settings tabs) and `1..N` `PluginEntry` objects.
  - Each `PluginEntry` owns its own `EntryManifest` (`id`, `module_id`, `name_key`, `icon`, `category`, `selection: SelectionScope`, `launcher`, `default_zone`, `min_size`, `menu_items`, `commands`) and view constructor.
  - `PluginRegistry::menu_items(ctx)` filters right-click menu items by `EntryManifest.selection.matches(ctx.track_ids.len())` so single-select right-click and multi-select right-click show distinct menus (omitting `SingleOnly` plugins on multi-select), and Command Center enforces `CommandContribution.selection.matches(selected_len)`.
- **Separated immutable mount slot `TabRecord.id` and unique logical `TabRecord.run_id`**:
  - Keep `TabRecord.id` as the immutable UUID mount handle used by `DockNode::Group`, `PopoutWindowState`, `TabRuntime`, `KeepAlive` leases, registered Tokio tasks, and GPUI element/focus IDs.
  - Add `TabRecord.run_id: String` and enforce global `(tab.plugin, tab.run_id)` uniqueness across all docked and popped-out tabs in both `WorkbenchState` and `rv_core::WorkspaceState::validate()`.
- **Automatic `+` menu hiding for active no-arg launchers**:
  - No-arg `LauncherContribution`s declare their deterministic `run_id` (e.g. `"live"`, `"queue"`, `"new"`).
  - Dock group `+` menus, empty-dock launcher lists, and tab context menu `"Open Panel >"` submenus hide any entry whose `(entry_id, launcher.run_id)` is currently open anywhere in `WorkspaceState.tabs`.
  - Global navigation/command surfaces (`View → Plugins` application menu, Command Center `>`, and global keyboard shortcuts such as `Cmd+T`) remain active and focus the existing tab on collision.
- **Opt-in dynamic tab titles & zero-remount `run_id` rebinding**:
  - Provide `PluginHost::set_title(Option<String>, cx)` for dynamic titles (falling back to localized `EntryManifest.name_key` when `None`) and `PluginHost::rebind_run_id(String, cx) -> bool` for in-place `run_id` promotion without remounting views or interrupting active streams.
- **Full 9-plugin migration**:
  - Split `lyrics`, `cover-viewer`, and `spectrogram` each into two distinct `PluginEntry` implementations (`*.live` global singleton + `*.track` file-targeted entry: `SingleOnly` for `lyrics.track`, `SingleOrMulti` with single-file / multi-file views for `cover-viewer.track` and `spectrogram.track`).
  - Convert `peak-meter`, `spectrum`, `oscilloscope`, and `transcode` to global singletons (`run_id = "live"` / `"queue"`).
  - Migrate `properties` (`SingleOrMulti`: single-file inspector/editor vs multi-file batch editor) to deterministic selection-set `run_id`s.
  - Redesign `chat` around `1 Session = 1 Tab` (`"new"` blank singleton promoted in place to `"session:<id>"`, dynamic session titles, session-aware history switching, non-destructive `+` new chat, and tab close on session delete).

### Non-Goals
- External / third-party dynamic plugin loading (settled in `docs/project-decisions.md`).
- Changes to SQLite database DDL (`crates/rv-db` schemas remain untouched).
- Backward-compatible deserialization of pre-change `settings.workspace` JSON documents (`sanitize_workspace` resets or filters invalid records cleanly).

### Anti-Goals
- Mutating `TabRecord.id` when `chat` promotes `"new"` to `"session:<id>"` (would invalidate GPUI focus keys, `TabRuntime` window caches, `KeepAlive` leases, active streaming `AbortHandle`s, and popout window bindings).
- Keeping `follow: bool` or `editing_track_id` dual-mode branches inside split `lyrics`, `cover-viewer`, or `spectrogram` views.
- Allowing any UI source file to exceed `1200` non-test lines (`xtask` Rule 3), relaxing any workspace lint, or breaking 10-locale i18n parity (`xtask` Rule 4).

---

## 3. Architectural Constraints

- **Crate dependency DAG (`xtask/src/rules/dag.rs`)**:
  - `rv-core` (Tier 0): `TabRecord`, `WorkspaceState`, `WorkspaceError` — pure data & validation, no GPUI or foreign types (Rule 8).
  - `rv-plugin-api` (Tier 5): `PluginModule`, `PluginEntry`, `EntryManifest`, `SelectionScope`, `LauncherContribution`, `LaunchPlan`, `ReopenAction`, `HostServices`, `PluginHost`.
  - `rv-plugin-*` (Tier 6): never depend on `rv-ui` or on one another; cross-entry launches go strictly through `HostServices::run_plugin_command` / `launch_default`.
  - `rv-ui` (Tier 7): `PluginRegistry`, `WorkbenchHost`, `WorkbenchState` launch/rebind/filter orchestration, dock menus, settings pages, playground, and integration tests.
- **`TabRuntime` & Window Affinity**:
  - `TabRuntime` (`crates/rv-ui/src/dock/tab_runtime.rs`) continues indexing mounted `AnyView`s by `(WindowId, tab.id)`, visibility by `tab.id`, `KeepAlive` leases by `tab.id`, and cancellable tasks by `tab.id`.
- **10-Locale i18n Parity (`xtask/src/rules/i18n.rs`)**:
  - Every new or renamed entry/command label key in `lyrics`, `cover-viewer`, `spectrogram`, or `shell` must be added across all 10 locale JSON files (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`) with matching `{placeholder}` tokens.
- **Lints & Safety**:
  - `#![forbid(unsafe_code)]`, `[lints] workspace = true`, `Debug` on all public types (`missing_debug_implementations`), zero `unwrap`/`panic` in production code.

---

## 4. Approaches Considered

### Approach 1 (Selected): Two-Tier `PluginModule` + `PluginEntry` with Separated `TabRecord.id` (Mount Slot) and `TabRecord.run_id` (Logical Identity)
- Introduce `PluginModule` (1 per plugin crate, holding module-level `settings_pages` and `Vec<Rc<dyn PluginEntry>>`) and `PluginEntry` (1 per launch form, returning `LaunchPlan { run_id, state, title, zone }`).
- Keep `TabRecord.id` as an immutable UUID mount handle while storing `TabRecord.run_id: String` and enforcing global `(tab.plugin, tab.run_id)` uniqueness in `WorkspaceState` and `WorkbenchState`.
- **Why selected**: Cleanly separates unrelated UI forms (e.g. `LiveLyricsView` vs `TrackLyricsView`), centralizes deduplication and `+` menu hiding in the host, keeps `run_id` opaque so arbitrary characters never corrupt GPUI element selectors, and allows `chat` to promote `"new"` → `"session:<id>"` mid-stream with zero view remount or focus loss.

### Approach 2 (Rejected): Two-Tier Registration with Single Combined `TabRecord.id = "{entry_id}:{run_id}"`
- Eliminate the separate UUID `TabRecord.id` and use `"{entry_id}:{run_id}"` directly as the key in `WorkspaceState.tabs`, `DockNode::Group`, `PopoutWindowState`, `TabRuntime`, and GPUI element IDs.
- **Why rejected**: Promoting `chat:new` to `chat:session:42` when the first prompt starts streaming would require atomically rewriting keys across the dock tree, popout window records, `TabRuntime` mounted view cache, keep-alive leases, registered task handles, and GPUI `use_keyed_state` focus handles, risking focus loss and view recreation mid-stream; arbitrary characters in plugin-generated `run_id`s would also leak into GPUI element IDs.

### Approach 3 (Rejected): Single `Plugin` per Crate with Host `run_id` Deduplication Parameter on `open_tab`
- Keep `1 crate = 1 PluginManifest` and merely add a `run_id` parameter to `HostServices::open_tab` plus a singleton flag on `new_tab_command`.
- **Why rejected**: Fails the core requirement that one plugin module register `N` distinct launch forms with independent manifests, icons, default dock zones, dirty-draft hooks, and decoupled view implementations.

---

## 5. Detailed Design

### 5.1 Workspace Identity & Validation (`crates/rv-core`)

Update `TabRecord` in `crates/rv-core/src/dock_tree.rs`:

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabRecord {
    /// Immutable host mount slot ID (UUID), used by dock groups, popouts, TabRuntime, and GPUI element IDs.
    pub id: String,
    /// Registered `PluginEntry` ID (e.g. `"lyrics.live"`, `"lyrics.track"`, `"chat"`).
    pub plugin: String,
    /// Plugin-assigned runtime instance ID, unique per `plugin` across the entire workspace.
    pub run_id: String,
    /// Optional dynamic tab title. When `None` (or whitespace-only), the host renders localized `EntryManifest.name_key`.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub state: serde_json::Value,
}
```

Update `WorkspaceError` and `WorkspaceState` in `crates/rv-core/src/workspace.rs`:
- Add error variants:
  - `EmptyRunId(String)` — `tab.run_id.is_empty()` for tab `key`.
  - `DuplicateRunId { plugin: String, run_id: String }` — two records in `self.tabs` share the same `(tab.plugin, tab.run_id)`.
- Add lookup helpers on `WorkspaceState`:
  - `pub fn find_tab_by_run_id(&self, plugin: &str, run_id: &str) -> Option<&TabRecord>`
  - `pub fn has_run_id(&self, plugin: &str, run_id: &str) -> bool`
- `WorkspaceState::validate()` enforces non-empty `run_id` and global `(plugin, run_id)` uniqueness across `self.tabs` (which covers every docked tab and every popped-out tab). Because `rv-app`'s `windows.syncWorkspace` and `settings.set` validators delegate to `WorkspaceState::validate()`, RPC callers inherit the exact same invariant.

### 5.2 Two-Tier Plugin API (`crates/rv-plugin-api`)

Replace `Plugin` and `PluginManifest` with `PluginModule`, `PluginEntry`, and `EntryManifest`:

```rust
/// One compiled-in plugin crate (e.g. `rv-plugin-lyrics`), grouping 1..N launch entries
/// and optional module-level settings pages.
pub trait PluginModule: 'static {
    fn id(&self) -> &'static str;

    /// Localized module display name used to group `settings_pages` in Settings and Command Center.
    fn name_key(&self) -> &'static str;

    fn entries(&self) -> &[Rc<dyn PluginEntry>];

    fn settings_pages(&self) -> &[SettingsPageContribution] {
        &[]
    }

    fn settings_page(
        &self,
        _page_id: &str,
        _host: PluginHost,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyView> {
        None
    }

    fn settings_search_entries(
        &self,
        _host: &PluginHost,
        _views: &[(&'static str, AnyView)],
        _cx: &App,
    ) -> Vec<SettingsSearchContribution> {
        Vec::new()
    }
}
```

*(Builder convenience: provide a concrete `SimplePluginModule` struct in `rv-plugin-api` for the 7 modules that have no settings pages so they need zero boilerplate trait impls beyond `SimplePluginModule::new(id, name_key, entries)`.)*

```rust
/// Declarative track-selection cardinality for a `PluginEntry` or `CommandContribution`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionScope {
    /// Does not require a track selection (no-arg panels, or commands runnable with 0+ selected tracks).
    Any,
    /// Accepts exactly 1 selected track (`len == 1`). Omitted from multi-select right-click menus.
    SingleOnly,
    /// Accepts 1 or more selected tracks (`len >= 1`). Shown in both single-select and multi-select
    /// right-click menus; the plugin renders its single-file UI for 1 track and multi-file UI for >=2 tracks.
    SingleOrMulti,
    /// Accepts 2 or more selected tracks (`len >= 2`). Omitted from single-select right-click menus.
    MultiOnly,
}

impl SelectionScope {
    pub const fn matches(self, selection_len: usize) -> bool {
        match self {
            Self::Any => true,
            Self::SingleOnly => selection_len == 1,
            Self::SingleOrMulti => selection_len >= 1,
            Self::MultiOnly => selection_len >= 2,
        }
    }
}

/// Static metadata for one launchable plugin form ("启动形态").
#[derive(Debug)]
pub struct EntryManifest {
    pub id: &'static str,
    pub module_id: &'static str,
    pub name_key: &'static str,
    pub icon: IconName,
    pub category: PluginCategory,
    /// Governs whether this entry's `menu_items` appear in single-select vs multi-select track context menus.
    pub selection: SelectionScope,
    /// Present only for no-arg forms that can be opened directly from Dock `+`, Empty Dock,
    /// `View -> Plugins`, and Command Center without a track selection.
    pub launcher: Option<LauncherContribution>,
    pub default_zone: DockZoneId,
    pub min_size: Size<Pixels>,
    pub menu_items: Vec<MenuContribution>,
    pub commands: Vec<CommandContribution>,
}

#[derive(Debug)]
pub struct CommandContribution {
    pub id: &'static str,
    pub label_key: &'static str,
    pub keywords: &'static [&'static str],
    pub shortcuts: &'static [Shortcut],
    pub native_menu: Option<NativeMenuSlot>,
    pub selection: SelectionScope,
    pub hidden: bool,
}

/// No-arg launch metadata for a `PluginEntry` (Dock `+`, Empty Dock, `"Open Panel >"`,
/// `View -> Plugins`, and Command Center panel opener).
#[derive(Debug)]
pub struct LauncherContribution {
    /// Deterministic runtime ID checked by the host to hide already-running entries from `+` menus
    /// (e.g. `"live"`, `"queue"`, `"new"`).
    pub run_id: &'static str,
    pub command_label_key: &'static str,
    pub keywords: &'static [&'static str],
}

/// Returned by a `PluginEntry` when asked to launch. The host resolves `(entry_id, run_id)`
/// against active workspace tabs to either open a new tab or focus/update the existing one.
#[derive(Debug)]
pub struct LaunchPlan {
    pub run_id: String,
    pub state: Value,
    pub title: Option<String>,
    pub zone: Option<DockZoneId>,
}

/// Whether the host should focus an existing tab after `PluginEntry::on_reopen` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReopenAction {
    Focus,
    /// Do not switch focus (used when `on_reopen` rejects an incompatible command with a warning toast).
    Stay,
}

pub trait PluginEntry: 'static {
    fn manifest(&self) -> &EntryManifest;

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView;

    /// Build the `LaunchPlan` for a no-arg launch (`LauncherContribution`).
    /// Defaults to `launcher.run_id` with `Value::Null` state and `None` title.
    fn plan_default(&self, _host: &PluginHost, _cx: &mut App) -> Option<LaunchPlan> {
        let launcher = self.manifest().launcher.as_ref()?;
        Some(LaunchPlan {
            run_id: launcher.run_id.to_owned(),
            state: Value::Null,
            title: None,
            zone: None,
        })
    }

    /// Build the `LaunchPlan` for a contributed command (`menu_items`, `commands`, or cross-plugin command).
    fn plan_command(
        &self,
        _command_id: &str,
        _invocation: Invocation,
        _host: &PluginHost,
        _cx: &mut App,
    ) -> Option<LaunchPlan> {
        None
    }

    /// Called when `plan_default` or `plan_command` returns a `run_id` that already exists in the workspace.
    /// `command_id` and `invocation` are `Some` for command launches and `None` for no-arg default launches.
    fn on_reopen(
        &self,
        _existing: &TabRecord,
        _command_id: Option<&str>,
        _invocation: Option<&Invocation>,
        _plan: &LaunchPlan,
        _host: &PluginHost,
        _cx: &mut App,
    ) -> ReopenAction {
        ReopenAction::Focus
    }

    fn has_unsaved_changes(&self, _tab: &TabRecord, _cx: &App) -> bool {
        false
    }

    fn reconcile_replaced_tab(
        &self,
        _previous: Option<&TabRecord>,
        _incoming: &mut TabRecord,
        _cx: &mut App,
    ) -> bool {
        false
    }

    /// Defaults to `O(1)` `run_id` comparison; overridden by `chat` so `"new"` -> `"session:<id>"`
    /// in-place promotion never retires the mounted view on workspace sync echoes.
    fn tab_subject_changed(&self, previous: &TabRecord, current: &TabRecord) -> bool {
        previous.run_id != current.run_id
    }
}
```

#### `HostServices` & `PluginHost` Changes (`crates/rv-plugin-api/src/host.rs`)
- **Removed**:
  - `HostServices::tabs_of`
  - `HostServices::open_tab`
  - `HostServices::focus_tab`
  - `NewTab`
  - `PluginHost::find_tab`
- **Kept / Added on `HostServices`**:
  - `fn set_tab_title(&self, tab_id: &str, title: Option<String>, cx: &mut App);` (existing; powers opt-in dynamic tab titles)
  - `fn set_tab_state_and_title(&self, tab_id: &str, state: Value, title: Option<String>, cx: &mut App);` (existing)
  - `fn has_running_tab(&self, entry_id: &str, run_id: &str, cx: &App) -> bool;`
  - `fn rebind_tab_run_id(&self, tab_id: &str, new_run_id: String, cx: &mut App) -> bool;`
    - Validates `!new_run_id.is_empty()` and checks that no *other* tab of the same `tab.plugin` already holds `new_run_id`.
    - Updates `record.run_id = new_run_id`, publishes workspace (so Dock `+` menus immediately re-render), and emits `HostEvent::TabStateChanged { tab_id }`.
  - `fn launch_default(&self, entry_id: &'static str, cx: &mut App);`
  - `fn run_plugin_command(&self, entry_id: &'static str, command: &'static str, invocation: Invocation, cx: &mut App);`
  - `fn open_settings_page(&self, module_id: &'static str, page: &'static str, cx: &mut App);`
  - `fn notify_plugin_settings_changed(&self, module_id: &'static str, cx: &mut App);`
- **Convenience helpers on `PluginHost`** (scoped to `self.tab_id`):
  - `pub fn run_id(&self, cx: &App) -> Option<String>`
  - `pub fn set_title(&self, title: Option<String>, cx: &mut App)`
  - `pub fn rebind_run_id(&self, new_run_id: impl Into<String>, cx: &mut App) -> bool`

### 5.3 Host Registry, Launch Orchestration & Menu Filtering (`crates/rv-ui`)

#### `PluginRegistry` (`crates/rv-ui/src/plugins/mod.rs`)
- `builtin_modules() -> Vec<Rc<dyn PluginModule>>` registers the 9 built-in crate modules (`module()`).
- At installation (`PluginRegistry::install(cx, modules)`), indexes:
  - `modules` by `module.id()` (asserting uniqueness)
  - `entries` by `entry.manifest().id` (asserting uniqueness and verifying `entry.manifest().module_id == module.id()`)
- Lookup APIs:
  - `entry(&self, entry_id: &str) -> Option<&Rc<dyn PluginEntry>>`
  - `module(&self, module_id: &str) -> Option<&Rc<dyn PluginModule>>`
  - `module_of_entry(&self, entry_id: &str) -> Option<&Rc<dyn PluginModule>>` (used by tab right-click context menu in `group_view/context_menu.rs` to show `"Plugin Settings..."` for any entry whose owning module contributes `settings_pages`, e.g. both `lyrics.live` and `lyrics.track` open `SettingsTab::Plugin { plugin: "lyrics", page: "lyrics" }`).
  - `settings_modules(&self) -> impl Iterator<Item = &Rc<dyn PluginModule>>`
  - `all_launchers(&self) -> Vec<&Rc<dyn PluginEntry>>`: all entries with `manifest.launcher.is_some()`, sorted by `manifest.category` (preserving registration order within the same category). Used by Application Menu `View → Plugins`, Command Center `>`, and shortcut registration.
  - `available_launchers(&self, workspace: &WorkspaceState) -> Vec<&Rc<dyn PluginEntry>>`: filters `all_launchers()` to entries where `!workspace.has_run_id(manifest.id, launcher.run_id)`. Used by:
    1. **Dock Group `+` Menu (`add_menu` in `crates/rv-ui/src/dock/group_view.rs`)**: when `available_launchers` is empty, the `+` button is rendered `.disabled(true)` so clicking it never opens an empty popup menu.
    2. **Empty Dock Launcher Buttons (`empty_dock` in `crates/rv-ui/src/dock/group_view.rs`)**: renders buttons only for `available_launchers`; when empty, shows the empty dock hint copy cleanly with zero buttons.
    3. **Tab Context Menu `"Open Panel >"` (`open_panel_menu` in `crates/rv-ui/src/dock/group_view/context_menu.rs`)**: disables the `"Open Panel"` submenu item when `available_launchers` is empty.
  - `menu_items(&self, ctx: &MenuContext) -> Vec<(&'static str, &MenuContribution)>`: filters contributed row menu items by `entry.manifest().selection.matches(ctx.track_ids.len())` before sorting by `(group, order)`. Consequently:
    - **Single-track right-click (`track_ids.len() == 1`)** displays `SingleOnly` and `SingleOrMulti` plugins (`cover-viewer.track`, `spectrogram.track`, `lyrics.track`, `properties`, `transcode`).
    - **Multi-track right-click (`track_ids.len() >= 2`)** completely omits `SingleOnly` plugins (`lyrics.track`) and displays only `SingleOrMulti` / `MultiOnly` plugins (`cover-viewer.track`, `spectrogram.track`, `properties`, `transcode`).
  - Command Center (`crates/rv-ui/src/layout/command_center.rs`) sets `row.disabled = !command.selection.matches(state.selected_track_ids().len())`, fixing the legacy bug where `SingleOnly` commands appeared enabled when multiple tracks were selected.

#### Unified Host Launch Pipeline (`crates/rv-ui/src/state/docks.rs`)
All launches — `launch_default` (from `+`, Empty Dock, `"Open Panel >"`, `View → Plugins`, Command Center, or `OpenPlugin` action) and `run_plugin_command` (from track row context menu, Command Center, keyboard shortcuts, or `HostServices`) — converge on one deferred host method `execute_entry_launch`:
1. Invoke `entry.plan_default(&host, cx)` or `entry.plan_command(command, invocation.clone(), &host, cx)` (with `host = plugin_host(None)`). If `None` or `plan.run_id.is_empty()`, return.
2. Check `self.workspace.find_tab_by_run_id(entry_id, &plan.run_id).cloned()`:
   - **Existing tab found (`existing`)**:
     - Construct tab-scoped `scoped_host = self.plugin_host(Some(existing.id.clone().into()))`.
     - Call `let action = entry.on_reopen(&existing, command_opt, invocation_opt, &plan, &scoped_host, cx);`.
     - If `action == ReopenAction::Focus`, call `self.focus_existing_tab(existing.id, cx)` (activates the tab in its dock group and opens its dock zone if collapsed, or focuses its popout OS window).
   - **No existing tab**:
     - Resolve target `(zone, group)` from `plan.zone`, `plugin_command_origin`, or `(entry.manifest().default_zone, None)`.
     - Insert `TabRecord { id: Uuid::new_v4().to_string(), plugin: entry_id.to_owned(), run_id: plan.run_id, title: plan.title, state: plan.state }` into `self.workspace`, publish workspace, and focus bottom popout if applicable.
3. For programmatic test/playground seeding, `WorkbenchState::open_plugin_tab(entry_id, run_id, zone, title, state, cx) -> String` requires an explicit non-empty `run_id` and routes through the same `(entry_id, run_id)` collision check (focusing and returning the existing `tab.id` if `(entry_id, run_id)` already exists).

#### Workspace Sanitization (`sanitize_workspace` in `crates/rv-ui/src/state/docks.rs`)
- Retains only tabs where `registry.entry(&record.plugin).is_some()`, `!record.run_id.is_empty()`, and `(record.plugin.clone(), record.run_id.clone())` has not already been seen (removing invalid or duplicate tab IDs from `workspace.docks` and pruning orphaned `popouts`).
- When `right` dock is open and empty on startup, seeds the default tab with `plugin = "chat"`, `run_id = "new"`, `title = None`, `state = Value::Null`.

#### Dynamic vs Static Tab Title Resolution (`localized_tab_title` in `crates/rv-ui/src/state/docks.rs`)
- If `tab.title` is `Some(t)` with `!t.trim().is_empty()`, return `t.clone()`.
- Otherwise look up `registry.entry(&tab.plugin)` and return `state.t(entry.manifest().name_key)`.
- Static entries never set `tab.title`, so locale switches automatically re-localize their tab chips, overflow menus, drag ghosts, and popout window titles.

---

### 5.4 Built-In Plugin Specifications (All 9 Crates)

| Crate (Module ID) | Settings Pages | Registered `PluginEntry` IDs | `SelectionScope` | Launcher (`+` Menu) | `run_id` Formula | Dynamic Title? |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `rv-plugin-lyrics` (`"lyrics"`) | `["lyrics"]` | ① `"lyrics.live"`<br>② `"lyrics.track"` | ① `Any`<br>② `SingleOnly` | ① `Some("live")`<br>② `None` | ① `"live"`<br>② `"track:{track_id}"` | ① Static (`lyrics.live.name`)<br>② Track title on open |
| `rv-plugin-cover-viewer` (`"cover-viewer"`) | `[]` | ① `"cover-viewer.live"`<br>② `"cover-viewer.track"` | ① `Any`<br>② `SingleOrMulti` | ① `Some("live")`<br>② `None` | ① `"live"`<br>② `"tracks:{sorted_csv}"` | ① Static (`coverViewer.live.name`)<br>② Track / count title |
| `rv-plugin-spectrogram` (`"spectrogram"`) | `[]` | ① `"spectrogram.live"`<br>② `"spectrogram.track"` | ① `Any`<br>② `SingleOrMulti` | ① `Some("live")`<br>② `None` | ① `"live"`<br>② `"tracks:{sorted_csv}"` | ① Static (`spectrogram.live.name`)<br>② Track / count title |
| `rv-plugin-peak-meter` (`"peak-meter"`) | `[]` | `"peak-meter"` | `Any` | `Some("live")` | `"live"` | Static (`peakMeter.name`) |
| `rv-plugin-spectrum` (`"spectrum"`) | `[]` | `"spectrum"` | `Any` | `Some("live")` | `"live"` | Static (`spectrum.name`) |
| `rv-plugin-oscilloscope` (`"oscilloscope"`) | `[]` | `"oscilloscope"` | `Any` | `Some("live")` | `"live"` | Static (`oscilloscope.name`) |
| `rv-plugin-transcode` (`"transcode"`) | `[]` | `"transcode"` | `SingleOrMulti` (menu)<br>`Any` (`Cmd+T` cmd) | `Some("queue")` | `"queue"` | Static (`transcode.name`) |
| `rv-plugin-properties` (`"properties"`) | `[]` | `"properties"` | `SingleOrMulti` | `None` (`Cmd+E`) | `"tracks:{sorted_csv}"` | Track title or batch label |
| `rv-plugin-chat` (`"chat"`) | `["providers", "skills", "mcp"]` | `"chat"` | `Any` | `Some("new")` | `"new"` or `"session:{id}"` | **Dynamic** (session title) |

#### Per-Module Behavioral Details

1. **`rv-plugin-lyrics` (`module()` -> `"lyrics"`)**:
   - **Entry `"lyrics.live"` (实时歌词)**:
     - `default_zone: DockZoneId::Right`, `icon: IconName::Captions`, `category: PluginCategory::View`, `launcher: Some(run_id: "live")`.
     - View `LiveLyricsView`: pure playback-following viewer (`PlayerChanged`, playhead sync timer while visible, bilingual/font/align/offset `⚙` popover, shared plugin settings sync). Holds zero editor state, draft store, or `TextareaState`.
     - Clicking the header `"编辑"` button (`lyrics-edit-toggle`) or empty-state `"开始编辑歌词"` (`lyrics-empty-edit`) button while `active_track_id` is `Some(track_id)` dispatches `host.services().run_plugin_command("lyrics.track", "edit", Invocation { track_ids: vec![track_id], worklist_id: host.services().active_worklist_id(cx), arg: None }, cx)`.
     - Omits the `"导入 .lrc"` (`lyrics-empty-import`) button in `LiveLyricsView` (using dedicated `lyrics.live.noLyricsDesc` copy across all 10 locales), because `.lrc` import stages an unsaved editor draft and belongs exclusively in `TrackLyricsView`.
   - **Entry `"lyrics.track"` (歌词查看/编辑)**:
     - `default_zone: DockZoneId::Right`, `icon: IconName::Captions`, `category: PluginCategory::Edit`, `selection: SelectionScope::SingleOnly`, `launcher: None`.
     - Contributes track context menu items `"view"` (`MenuGroup::View`, order 30) and `"edit"` (`MenuGroup::Edit`, order 20) (`enabled: |_| true`, automatically hidden by `PluginRegistry::menu_items` whenever `track_ids.len() != 1`), plus commands `"view"` and `"edit"` (`selection: SelectionScope::SingleOnly`).
     - `plan_command`: extracts `[track_id]` (`track_id > 0`), returns `run_id = format!("track:{track_id}")`, `state = encode_state(&TrackLyricsTabState { track_id, mode, config: LyricsConfig::default() })`, `title = host.services().cached_track_title(track_id, cx)`.
     - `on_reopen`: when `command_id` requests `LyricsMode::Edit` or `LyricsMode::View` different from `existing`'s mode, updates `existing`'s persisted state to the requested mode unless `has_unsaved_changes(existing, cx)` is true (preserving unsaved user drafts); returns `ReopenAction::Focus`.
     - View `TrackLyricsView`: permanently bound to `track_id` (no `follow` or `editing_track_id`); refreshes `host.set_title(...)` when track metadata loads if `title` was absent at launch; implements View mode, Tap-to-Sync & Raw LRC Edit mode, atomic disk/tag save, and `has_unsaved_changes`.

2. **`rv-plugin-cover-viewer` (`module()` -> `"cover-viewer"`)**:
   - **Entry `"cover-viewer.live"` (实时封面)**:
     - `default_zone: DockZoneId::Right`, `icon: IconName::Image`, `category: PluginCategory::View`, `selection: SelectionScope::Any`, `launcher: Some(run_id: "live")`.
     - Follows `PlayerChanged` track artwork with zoom/pan persisted in `LiveCoverState { zoom, pan }`.
   - **Entry `"cover-viewer.track"` (封面查看)**:
     - `default_zone: DockZoneId::Right`, `icon: IconName::Image`, `category: PluginCategory::View`, `selection: SelectionScope::SingleOrMulti`, `launcher: None`.
     - Contributes track context menu `"view"` (`enabled: |context| if context.track_ids.len() == 1 { context.row_has_cover } else { true }`) and command `"view"` (`selection: SelectionScope::SingleOrMulti`).
     - Renders single-file zoom/pan cover viewer when 1 track is passed, and `gallery.rs` multi-track cover grid when `>= 2` tracks are passed.
     - `plan_command("view")`: computes `run_id = canonical_tracks_run_id(&invocation.track_ids)?`, `title = if key.len() == 1 { cached_track_title(key[0]) } else { Some(gallery_title(key.len())) }`.

3. **`rv-plugin-spectrogram` (`module()` -> `"spectrogram"`)**:
   - **Entry `"spectrogram.live"` (实时声谱图)**:
     - `default_zone: DockZoneId::Bottom`, `icon: IconName::ChartArea`, `category: PluginCategory::Analyze`, `selection: SelectionScope::Any`, `launcher: Some(run_id: "live")`.
     - Follows the currently playing track (`PlayerChanged`) with its own `SpectrogramConfig`.
   - **Entry `"spectrogram.track"` (声谱查看)**:
     - `default_zone: DockZoneId::Bottom`, `icon: IconName::ChartArea`, `category: PluginCategory::Analyze`, `selection: SelectionScope::SingleOrMulti`, `launcher: None`.
     - Contributes track context menu `"inspect"` (`enabled: |_| true`) and command `"inspect"` (`selection: SelectionScope::SingleOrMulti`).
     - Renders single-file spectrogram view for 1 track and multi-file A/B comparison view (`SideBySide`, `Stack`, `Wipe`, `Diff`) for `>= 2` tracks.
     - `plan_command("inspect")`: deduplicates and truncates to `MAX_COMPARE_TRACKS` (emitting `spectrogram.toast.maxTracks` info toast if truncated), computes `run_id = canonical_tracks_run_id(&ids)?`, and sets `title` (track title for 1 track, localized `spectrogram.tab.count` for multiple).

4. **`rv-plugin-peak-meter`, `rv-plugin-spectrum`, `rv-plugin-oscilloscope`**:
   - Each exports a single-entry `SimplePluginModule` (`"peak-meter"`, `"spectrum"`, `"oscilloscope"`) with `launcher: Some(LauncherContribution { run_id: "live", ... })` and `plan_default` encoding its default analyzer state (`PeakMeterState::default()`, `SpectrumState::default()`, `OscilloscopeState::default()`).
   - Once opened, each disappears from `+` / Empty Dock / `"Open Panel >"` until closed; invoking from `View → Plugins` or Command Center focuses the running tab.

5. **`rv-plugin-transcode` (`module()` -> `"transcode"`)**:
   - Single entry `"transcode"`, `selection: SelectionScope::SingleOrMulti`, `launcher: Some(LauncherContribution { run_id: "queue", command_label_key: "transcode.command.open", keywords: &["ffmpeg", "convert"] })`, `menu_items: [add, transcode-as]`, `commands: [add (Cmd+T, NativeMenuSlot::Edit, selection: SelectionScope::Any)]`.
   - `plan_default` (invoked from Dock `+`, Empty Dock, `"Open Panel >"`, and `View → Plugins`): returns `run_id = "queue"` with empty `TranscodeTabState::default()` so opening the panel never implicitly enqueues highlighted table rows.
   - `plan_command("add")` (invoked from track row context menu `"add"` / `"transcode-as"`, `Edit → Transcode`, or `Cmd+T` with `selection_invocation()`): returns `run_id = "queue"` seeded with `invocation.track_ids` (if any), `worklist_id`, and optional preset from `invocation.arg`.
   - `on_reopen`:
     - When `command_id != Some("add")` or `invocation` has empty `track_ids`: returns `ReopenAction::Focus`.
     - When adding tracks while `running_queue(host, cx).is_some()`: pushes `"transcode.running"` `ToastTone::Warn` and returns `ReopenAction::Stay`.
     - When existing queue has tracks bound to a different `worklist_id`: pushes `"transcode.queue.worklistConflict"` `ToastTone::Warn` and returns `ReopenAction::Stay`.
     - Otherwise appends deduplicated `track_ids` (and updates `preset_id` if specified via `transcode-as`), persists state via `set_tab_state`, and returns `ReopenAction::Focus`.

6. **`rv-plugin-properties` (`module()` -> `"properties"`)**:
   - Single entry `"properties"`, `selection: SelectionScope::SingleOrMulti`, `launcher: None`, `default_zone: DockZoneId::Bottom`, `menu_items: [view, edit]`, `commands: [edit (Cmd+E, NativeMenuSlot::Edit, selection: SelectionScope::SingleOrMulti), view (selection: SelectionScope::SingleOrMulti)]`.
   - Renders `SingleView` when 1 track is passed and `BatchView` when `>= 2` tracks are passed.
   - `plan_command("view" | "edit")`: computes `run_id = canonical_tracks_run_id(&invocation.track_ids)?`.
   - `on_reopen`: flips `PropertiesTabState.mode` to the newly requested mode unless switching to `View` while unsaved or in-flight single/batch edits exist; returns `ReopenAction::Focus`.

7. **`rv-plugin-chat` (`module()` -> `"chat"`)**:
   - Module owns settings pages `providers`, `skills`, `mcp`.
   - Single entry `"chat"`, `default_zone: DockZoneId::Right`, `icon: IconName::MessageSquare`, `category: PluginCategory::Ai`, `launcher: Some(LauncherContribution { run_id: "new", command_label_key: "shell.dock.newChat", ... })`.
   - Additional command `"open-session"` (internal/programmatic command taking `invocation.arg = Some("<conversation_id>")`, not shown in Command Center — see Builder Calls below):
     - `plan_command("open-session")`: parses positive `conversation_id: i64` from `invocation.arg`, returns `LaunchPlan { run_id: format!("session:{conversation_id}"), state: encode_state(&ChatTabState { conversation_id: Some(conversation_id), ..Default::default() }), title: None, zone: None }`.
   - **Lifecycle & Title Rules (`1 Session = 1 Tab`)**:
     - **Blank `"new"` tab**: `run_id == "new"`, `chat.conversation_id == None`, `TabRecord.title == None` (tab bar displays localized `"agent.name"`). Because `("chat", "new")` is active, `AI 对话` is hidden from Dock `+` / Empty Dock / `"Open Panel >"`.
     - **First prompt creates session**: when `StreamNote::ConversationCreated(summary)` arrives, `ChatView` sets `self.chat.conversation_id = Some(summary.id)`, calls `self.host.rebind_run_id(format!("session:{}", summary.id), cx)`, and syncs dynamic title (`summary.title` if non-empty, else localized `"agent.tab.defaultTitle"`). Because `tab.id` does not change, the active stream, `KeepAlive`, input focus, and popout window continue without interruption, and `"new"` immediately becomes available again in Dock `+`.
     - **Dynamic title synchronization**: whenever `ChatView` loads conversations (`reload_conversations`), receives `ConversationCreated`, or completes `commit_rename`, if `self.chat.conversation_id` is `Some(id)`, it resolves the session's current non-empty title (falling back to `"agent.tab.defaultTitle"`) and updates `TabRecord.title` via `host.set_title(Some(resolved), cx)` whenever changed.
     - **Selecting a session from History (`select_conversation(id)`)**:
       1. Target `target_run_id = format!("session:{id}")`.
       2. If `self.chat.conversation_id == Some(id)`: close history popover and do nothing.
       3. If `self.host.services().has_running_tab("chat", &target_run_id, cx)`: close history popover and call `self.host.services().run_plugin_command("chat", "open-session", Invocation { track_ids: vec![], worklist_id: None, arg: Some(id.to_string().into()) }, cx)` so the host focuses that existing session tab.
       4. Else if `self.host.run_id(cx).as_deref() == Some("new")` and `!self.busy_action && !self.is_streaming()`: rebind this blank tab in place via `self.host.rebind_run_id(target_run_id, cx)`, load conversation `id` and its title into `self`, and persist state/title (freeing `"new"` back to Dock `+`).
       5. Else (current tab is already bound to another session): close history popover and dispatch `"open-session"` for `id`, opening a new sibling tab in the current dock group and focusing it while leaving the current session tab intact.
     - **Header `+` ("New Conversation", `chat-new-btn`)**: calls `self.host.services().launch_default("chat", cx)` — focuses the existing `"new"` tab if one is already open, or opens a new `"new"` tab in the current dock group without clearing the current session tab.
     - **Deleting a session (`delete_active`)**: once `agent_conversation_delete` succeeds, closes this tab via `self.host.services().close_tab(tab_id, cx)`.
     - **`tab_subject_changed`**: returns `false` when `previous.run_id == "new"` and `current.run_id.starts_with("session:")`; otherwise `previous.run_id != current.run_id`.
     - **Single-session simplification**: because a `ChatView` instance never switches between multiple active sessions (`session:A` ↔ `session:B`), `ChatView::background_conversations` (the old per-pane multi-conversation view cache) can be removed cleanly.

---

## 6. Builder Calls & What's Left to the Builder

### Settled Calls (Marked for Review)
1. **Command Center visibility for internal commands**: Add `pub hidden: bool` (or `CommandVisibility`) on `CommandContribution` (default `false`) so internal cross-view commands like `chat`'s `"open-session"` (or commands requiring programmatic `arg`) do not clutter `Cmd+K` Command Center while still using the single unified `run_plugin_command` launch pipeline.
2. **Dock `+` menu element IDs**: Keep stable element IDs `dock-menu-{entry_id}` (e.g. `dock-menu-lyrics.live`, `dock-menu-cover-viewer.live`, `dock-menu-spectrogram.live`, `dock-menu-peak-meter`, `dock-menu-chat`).
3. **Disabling empty `+` / `"Open Panel >"` menus**: When all 8 no-arg launchers (`lyrics.live`, `cover-viewer.live`, `spectrogram.live`, `peak-meter`, `spectrum`, `oscilloscope`, `transcode`, and `chat`'s `"new"` tab) are simultaneously open, disable the Dock Group `+` button and Tab Context Menu `"Open Panel >"` row rather than opening an empty menu.
4. **Cross-dock focus behavior for existing `run_id`s**: When an existing `(entry_id, run_id)` is focused (via track right-click, `View → Plugins`, Command Center, shortcut, or Chat History), `focus_existing_tab` activates it in its current dock group (opening that dock zone if collapsed) or brings its popped-out window to the front without moving the tab across zones.
5. **`transcode` panel launcher vs `Cmd+T` / `Edit` menu selection action**: Dock `+` / Empty Dock / `View → Plugins` (`LauncherContribution`) opens an empty `"queue"` without reading table selection, whereas `Cmd+T` and `Edit → Transcode` stay bound to `"add"` (`selection: SelectionScope::Any`) so pressing `Cmd+T` with tracks selected continues seeding/appending those tracks into `"queue"` (and with no selection simply opens/focuses `"queue"`).
6. **`lyrics.live` empty-state actions**: `LiveLyricsView` keeps the `"编辑"` quick-jump button (forwarding to `"lyrics.track"` `"edit"` for the active track) and omits the `"导入 .lrc"` draft-staging button so all `.lrc` file import and unsaved draft state live solely in `TrackLyricsView`.
7. **`cover-viewer.track` multi-select enablement**: On single-select right-click (`len == 1`), `"查看封面"` remains gated by `context.row_has_cover`; on multi-select right-click (`len >= 2`), `"查看封面"` is enabled so mixed selections (some tracks with covers, some with placeholders) open the cover gallery grid cleanly.

### Left to the Builder
- Internal module layout inside `crates/plugins/lyrics/src/`, `crates/plugins/cover-viewer/src/`, and `crates/plugins/spectrogram/src/` (sharing pure rendering/parsing helpers between `live` and `track` views while keeping every file well below the 1200 non-test line guardrail).
- Exact localized copy for the new split-entry names (`lyrics.live.name`, `lyrics.track.name`, `coverViewer.live.name`, `coverViewer.track.name`, `spectrogram.live.name`, `spectrogram.track.name`, etc.) across all 10 locale catalogs.
- Updating `crates/rv-ui/examples/playground.rs`, unit tests, dock tests, plugin integration tests (`crates/rv-ui/tests/plugins/*.rs`), and GPU rendering tests (`crates/rv-ui/tests/rendering.rs`) to match the new `PluginModule`/`PluginEntry` IDs, explicit `run_id`s, analyzer singletons, `+` menu hiding, and `1 Session = 1 Tab` Chat behavior.
