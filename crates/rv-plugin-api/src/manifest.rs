use std::fmt;

use gpui_kit::assets::IconName;
use gpui_kit::{App, Pixels, SharedString, Size, px};
use serde_json::Value;

use crate::PluginHost;

/// Default minimum size for a canvas block or tool window.
pub const DEFAULT_MIN_SIZE: Size<Pixels> = Size {
    width: px(200.),
    height: px(140.),
};

/// Where a plugin entry mounts in the desktop shell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SurfaceKind {
    /// Assemblable block on the main 24x16 grid canvas (may be standalone Block or in a Group).
    CanvasBlock { default_span: (u16, u16) },
    /// Standalone OS window opened by context menus, shortcuts, or commands. Closing (`×`) destroys it.
    ToolWindow { default_size: Size<Pixels> },
}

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
    /// Present only for no-arg forms that can be opened directly from `+ Add Block`,
    /// `View -> Plugins`, and Command Center without a track selection.
    pub launcher: Option<LauncherContribution>,
    pub surface: SurfaceKind,
    pub min_size: Size<Pixels>,
    pub menu_items: Vec<MenuContribution>,
    pub commands: Vec<CommandContribution>,
}

/// No-arg launch metadata for a `PluginEntry` (`+ Add Block`, `View -> Plugins`,
/// and Command Center block opener).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LauncherContribution {
    /// Deterministic runtime ID checked by the host to hide already-running entries from `+` menus
    /// (e.g. `"live"`, `"queue"`, `"new"`).
    pub run_id: &'static str,
    pub command_label_key: &'static str,
    pub keywords: &'static [&'static str],
}

/// Returned by a `PluginEntry` when asked to launch. The host resolves `(entry_id, run_id)`
/// against active workspace tabs or tool windows to either open a new instance or focus/update the existing one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub run_id: String,
    pub state: Value,
    pub title: Option<String>,
}

/// Whether the host should focus an existing tab after `PluginEntry::on_reopen` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReopenAction {
    Focus,
    /// Do not switch focus (used when `on_reopen` rejects an incompatible command with a warning toast).
    Stay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PluginCategory {
    Edit,
    View,
    Analyze,
    Ai,
    Tool,
}

pub struct MenuContribution {
    pub id: &'static str,
    pub group: MenuGroup,
    pub order: i32,
    pub label_key: fn(&MenuContext) -> &'static str,
    pub enabled: fn(&MenuContext) -> bool,
    pub action: MenuItemAction,
}

impl fmt::Debug for MenuContribution {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MenuContribution")
            .field("id", &self.id)
            .field("group", &self.group)
            .field("order", &self.order)
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MenuGroup {
    View,
    Edit,
    Process,
}

pub enum MenuItemAction {
    Command(&'static str),
    Submenu(fn(&MenuContext, &PluginHost, &App) -> Vec<SubmenuItem>),
}

impl fmt::Debug for MenuItemAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(command) => formatter.debug_tuple("Command").field(command).finish(),
            Self::Submenu(_) => formatter.debug_tuple("Submenu").finish_non_exhaustive(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmenuItem {
    pub id: SharedString,
    pub label: SharedString,
    pub command: &'static str,
    pub arg: Option<SharedString>,
}

/// Action carried by a host-resolved track context-menu item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedTrackMenuAction {
    Command(&'static str),
    Submenu(Vec<SubmenuItem>),
}

/// Host-aggregated track context-menu item exposed to decoupled track-list plugins.
#[derive(Debug, Clone)]
pub struct ResolvedTrackMenuItem {
    pub plugin_id: &'static str,
    pub item_id: &'static str,
    pub group: MenuGroup,
    pub icon: IconName,
    pub label: SharedString,
    pub enabled: bool,
    pub action: ResolvedTrackMenuAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuContext {
    pub track_ids: Vec<i64>,
    pub worklist_id: Option<i64>,
    pub row_has_cover: bool,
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

#[derive(Debug)]
pub struct Shortcut {
    pub mac: &'static str,
    pub other: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeMenuSlot {
    Edit,
}

#[derive(Debug)]
pub struct SettingsPageContribution {
    pub id: &'static str,
    pub label_key: &'static str,
    pub icon: IconName,
}

#[derive(Debug)]
pub struct SettingsSearchContribution {
    pub page_id: &'static str,
    pub item_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Invocation {
    pub track_ids: Vec<i64>,
    pub worklist_id: Option<i64>,
    pub arg: Option<SharedString>,
}
