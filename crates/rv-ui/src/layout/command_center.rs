//! Command palette. Search mode quick-finds tracks; `>` runs commands.

use crate::plugins::{PluginRegistry, tab_icon};
use crate::state::{CommandCenterMode, Modal, SettingsTab, WorkbenchState};
use gpui_kit::Focusable;
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, IntoElement, KeyBinding, NoAction, ParentElement, Render, SharedString,
    Styled, Subscription, Window, div, px,
};
use rv_components::MonoKbd;
use rv_components::{
    AlertBanner, AlertTone, CommandState, Divider, DividerTone, EmptyDensity, EmptyState, Icon,
    InputEvent, InputState, ModalDialog, MonoCommand, MonoCommandGroup, MonoCommandItem,
};
use rv_components::{ControlSize, MonoButton, MonoButtonVariant, MonoInput};
use rv_core::{LibraryQuery, LibraryView, MenuAction, TrackRow};
use rv_plugin_api::PluginCategory;
use rv_ui_kit::theme::metrics;
use rv_ui_kit::theme::tabular_font_features;

/// Command palette geometry: search row, result list and whole-dialog height caps.
const SEARCH_ROW_H: gpui_kit::Rems = gpui_kit::rems(48. / rv_core::REM_BASE_PX);
const RESULTS_MAX_H: gpui_kit::Pixels = px(360.);
const PALETTE_MAX_H: gpui_kit::Pixels = px(480.);

/// Quick-find and `>` command palette.
pub struct CommandCenter {
    state: Entity<WorkbenchState>,
    input: Entity<InputState>,
    search_key: Option<(Option<i64>, String, u64)>,
    search_generation: u64,
    track_results: Option<Result<Vec<TrackRow>, rv_core::RpcErrorPayload>>,
    #[cfg(test)]
    next_search_gate: Option<crate::test_support::CompletionGate>,
    command: Entity<CommandState>,
    synced_query: String,
    synced_placeholder: String,
    was_open: bool,
    last_loading: bool,
    applying_query: bool,
    _sub: Subscription,
    _state_sub: Subscription,
}

crate::impl_debug_non_exhaustive!(CommandCenter);

impl CommandCenter {
    pub fn new(state: Entity<WorkbenchState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let _sub = cx.subscribe(&input, {
            let state = state.clone();
            move |this, input, event, cx| match event {
                InputEvent::Change => {
                    if this.applying_query {
                        return;
                    }
                    let text = input.read(cx).value().to_string();
                    if text == this.synced_query {
                        return;
                    }
                    this.synced_query = text.clone();
                    state.update(cx, |state, cx| state.set_command_center_query(text, cx));
                }
                InputEvent::PressEnter {
                    secondary: false, ..
                } if !input.read(cx).is_composing() => {
                    this.confirm_selected(cx);
                }
                _ => {}
            }
        });
        let _state_sub = cx.observe(&state, |this, _, cx| this.sync_track_search(cx));
        // Only buttons bypass Command/Dialog Confirm so their native Enter click wins.
        cx.bind_keys([KeyBinding::new(
            "enter",
            NoAction,
            Some("Dialog > CommandCenterButton"),
        )]);
        Self {
            state,
            input,
            search_key: None,
            search_generation: 0,
            track_results: None,
            #[cfg(test)]
            next_search_gate: None,
            command: cx.new(|cx| CommandState::new(window, cx)),
            synced_query: String::new(),
            synced_placeholder: String::new(),
            was_open: false,
            last_loading: false,
            applying_query: false,
            _sub,
            _state_sub,
        }
    }

    #[cfg(test)]
    pub(crate) fn gate_search_for_test(&mut self, gate: crate::test_support::CompletionGate) {
        self.next_search_gate = Some(gate);
    }
}

impl Render for CommandCenter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let allowed = self.state.read(cx).allows_modal(Modal::CommandCenter);
        let open = allowed && self.state.read(cx).command_center_open();
        let theme = self.state.read(cx).mono_theme();
        if !open {
            self.was_open = false;
            let closed_id = if allowed {
                "command-center-closed"
            } else {
                "command-center-covered"
            };
            return div()
                .child(div().id(closed_id).test_support())
                .child(ModalDialog::new("command-center-popover", theme).open(false))
                .into_any_element();
        }
        let just_opened = !self.was_open;
        self.was_open = true;
        let query = self.state.read(cx).command_center_query().to_owned();
        let placeholder = self
            .state
            .read(cx)
            .t("shell.commandCenter.placeholder")
            .to_owned();
        if self.synced_placeholder != placeholder {
            self.synced_placeholder = placeholder.clone();
            self.input.update(cx, |input, cx| {
                input.set_placeholder(placeholder.clone(), window, cx);
            });
        }
        if self.synced_query != query {
            self.synced_query = query.clone();
            self.applying_query = true;
            self.input.update(cx, |input, cx| {
                input.set_value(query.clone(), window, cx);
            });
            self.applying_query = false;
        }
        if just_opened {
            self.command = cx.new(|cx| CommandState::new(window, cx));
            self.input
                .update(cx, |input, cx| input.select_all(window, cx));
        }
        let loading = self.search_key.is_some() && self.track_results.is_none();
        self.command.update(cx, |command, cx| {
            command.set_query(query.clone(), window, cx);
        });
        if just_opened || self.last_loading != loading {
            self.last_loading = loading;
            self.input
                .update(cx, |input, cx| input.set_loading(loading, window, cx));
        }
        let entries = self.entries(cx);
        let mode = self.state.read(cx).command_center_mode();
        let command_label = SharedString::from(self.state.read(cx).t("shell.command.open"));
        let empty = self.state.read(cx).t("shell.command.empty");
        let state = self.state.clone();
        let input_state = self.input.clone();
        let viewport_w = self.state.read(cx).viewport().0 as f32;
        let width = (viewport_w - 24.0).clamp(280.0, 620.0);
        let show_clear = !query.is_empty();
        let error = self
            .track_results
            .as_ref()
            .and_then(|result| result.as_ref().err())
            .map(ToString::to_string);
        let has_error = error.is_some();
        let clear = state.clone();
        let clear_input = input_state.clone();
        let close = state.clone();
        let header = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(SEARCH_ROW_H)
                    .px(metrics::SPACE_12)
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        Icon::new(if mode == CommandCenterMode::Command {
                            IconName::Command
                        } else {
                            IconName::Search
                        })
                        .size(metrics::ICON_SIZE_MD)
                        .flex_shrink_0()
                        .text_color(
                            if mode == CommandCenterMode::Command {
                                theme.accent
                            } else {
                                theme.fg_3
                            },
                        ),
                    )
                    .child(
                        div().flex_1().min_w(px(0.)).child(
                            MonoInput::new(&input_state, theme)
                                .size(ControlSize::Default)
                                .id("command-center-input")
                                .aria_label(state.read(cx).t("shell.command.open"))
                                .appearance(false),
                        ),
                    )
                    .when(show_clear, |this| {
                        let clear_key = clear.clone();
                        let clear_input_key = clear_input.clone();
                        this.child(
                            div()
                                .key_context("CommandCenterButton")
                                .on_key_down(move |event, window, cx| {
                                    if event.keystroke.key == "enter" {
                                        cx.stop_propagation();
                                        clear_key.update(cx, |state, cx| {
                                            state.set_command_center_query(String::new(), cx);
                                        });
                                        clear_input_key
                                            .update(cx, |input, cx| input.focus(window, cx));
                                    }
                                })
                                .child(
                                    MonoButton::icon_only(
                                        "command-center-clear",
                                        IconName::Eraser,
                                        state.read(cx).t("library.search.clear"),
                                    )
                                    .variant(MonoButtonVariant::Ghost)
                                    .size(ControlSize::Compact)
                                    .build(&theme, cx)
                                    .on_click(
                                        move |_, window, cx| {
                                            cx.stop_propagation();
                                            clear.update(cx, |state, cx| {
                                                state.set_command_center_query(String::new(), cx);
                                            });
                                            clear_input
                                                .update(cx, |input, cx| input.focus(window, cx));
                                        },
                                    ),
                                ),
                        )
                    })
                    .child({
                        let close_key = close.clone();
                        div()
                            .key_context("CommandCenterButton")
                            .on_key_down(move |event, _, cx| {
                                if event.keystroke.key == "enter" {
                                    cx.stop_propagation();
                                    close_key
                                        .update(cx, |state, cx| state.close_command_center(cx));
                                }
                            })
                            .child(
                                MonoButton::icon_only(
                                    "command-center-close",
                                    IconName::X,
                                    state.read(cx).t("shell.close"),
                                )
                                .variant(MonoButtonVariant::Ghost)
                                .build(&theme, cx)
                                .on_click(move |_, _, cx| {
                                    close.update(cx, |state, cx| state.close_command_center(cx));
                                }),
                            )
                    }),
            )
            .child(Divider::horizontal(theme).tone(DividerTone::Default))
            .when_some(error.clone(), |this, error| {
                this.child(
                    AlertBanner::new(
                        "command-search-error",
                        AlertTone::Err,
                        state.read(cx).t("shell.command.trackSearchError"),
                        error,
                        theme,
                    )
                    .compact(),
                )
            })
            .when(loading, |this| {
                let label = state.read(cx).t("shell.command.searchingTracks");
                this.child(
                    div()
                        .id("command-searching")
                        .role(gpui_kit::Role::Status)
                        .aria_label(label.clone())
                        .text_color(theme.fg_3)
                        .px(metrics::SPACE_8)
                        .py(metrics::SPACE_4)
                        .child(label)
                        .test_support(),
                )
            });
        let mut command = MonoCommand::new(&self.command)
            .searchable(false)
            .filterable(false)
            .bordered(false)
            .max_h(RESULTS_MAX_H)
            .empty(move |_, _, _| {
                div().when(!has_error && !loading, |this| {
                    this.child(
                        EmptyState::new(
                            "command-empty",
                            IconName::SearchX,
                            empty.clone(),
                            "",
                            theme,
                        )
                        .density(EmptyDensity::Compact),
                    )
                })
            });
        let mut kinds = Vec::new();
        for entries in entries.chunk_by(|left, right| left.group == right.group) {
            kinds.push(
                entries
                    .iter()
                    .map(|entry| entry.kind.clone())
                    .collect::<Vec<_>>(),
            );
            command = command.group(
                MonoCommandGroup::new()
                    .label(entries[0].group.to_uppercase())
                    .items(entries.iter().cloned().map(|entry| {
                        MonoCommandItem::new(entry.id.clone(), entry.label.clone())
                            .keywords(entry.keywords.clone())
                            .disabled(entry.disabled)
                            .child(move |_, cx| {
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .gap(metrics::SPACE_8)
                                    .text_size(metrics::FONT_SIZE_MD)
                                    .child(
                                        Icon::new(entry.icon)
                                            .size(metrics::ICON_SIZE_MD)
                                            .flex_shrink_0(),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(entry.label.clone()),
                                    )
                                    .children(entry.hint.clone().map(|hint| {
                                        if matches!(
                                            entry.kind,
                                            EntryKind::Menu(_) | EntryKind::PluginCommand { .. }
                                        ) && let Ok(keystroke) =
                                            gpui_kit::Keystroke::parse_with_os(
                                                &hint,
                                                cx.platform_info().os,
                                            )
                                        {
                                            MonoKbd::new(keystroke, theme).into_any_element()
                                        } else {
                                            div()
                                                .flex_shrink_0()
                                                .text_size(metrics::FONT_SIZE_XS)
                                                .text_color(theme.fg_3)
                                                .font_features(tabular_font_features())
                                                .child(hint)
                                                .into_any_element()
                                        }
                                    }))
                            })
                    })),
            );
        }
        let state = self.state.clone();
        command = command.on_confirm(move |index, _, cx| {
            if let Some(kind) = kinds
                .get(index.section)
                .and_then(|group| group.get(index.row))
            {
                run_kind(kind, &state, cx);
            }
        });
        let close_state = self.state.clone();
        let input_focus = self.input.read(cx).focus_handle(cx);
        let modal = ModalDialog::new("command-center-popover", theme)
            .open(true)
            .accessibility_label(command_label.clone())
            .initial_focus(input_focus)
            .width(px(width))
            .max_width(px(width))
            .max_height(PALETTE_MAX_H)
            .radius(rv_core::RADIUS_2XL)
            .p(metrics::SPACE_0)
            .gap(metrics::SPACE_0)
            .overflow_hidden()
            .on_close(move |_, cx| {
                close_state.update(cx, |state, cx| state.close_command_center(cx));
            })
            .child(
                div()
                    .id("command-results")
                    .aria_label(command_label.clone())
                    .test_support()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(
                        command
                            .list_id("command-list-container")
                            .list_aria_label(command_label),
                    ),
            );
        modal.into_any_element()
    }
}

impl CommandCenter {
    fn sync_track_search(&mut self, cx: &mut Context<Self>) {
        let key = track_search_key(self.state.read(cx));
        if self.search_key == key {
            return;
        }
        self.search_key = key.clone();
        self.track_results = None;
        self.search_generation = self.search_generation.wrapping_add(1);
        cx.notify();
        let generation = self.search_generation;
        let Some((worklist, text, _)) = key else {
            return;
        };
        let app = self.state.read(cx).app().clone();
        #[cfg(test)]
        let gate = self.next_search_gate.take();
        let task = cx.background_spawn(async move {
            app.query_tracks(&LibraryQuery {
                view: if worklist.is_some() {
                    None
                } else {
                    Some(LibraryView::All)
                },
                worklist_id: worklist,
                text: Some(text),
                limit: Some(8),
                ..LibraryQuery::default()
            })
            .map(|page| page.rows)
        });
        cx.spawn(async move |this, cx| {
            let rows = task.await;
            #[cfg(test)]
            let finished = crate::test_support::CompletionGate::wait(gate).await;
            let _ = this.update(cx, |this, cx| {
                if this.search_key.is_some() && this.search_generation == generation {
                    this.track_results = Some(rows);
                    cx.notify();
                }
            });
            #[cfg(test)]
            let _ = finished.map(|finished| finished.send(()));
        })
        .detach();
    }

    fn entries(&self, cx: &App) -> Vec<Entry> {
        let state = self.state.read(cx);
        let tracks = self
            .track_results
            .as_ref()
            .filter(|_| self.search_key == track_search_key(state))
            .and_then(|result| result.as_ref().ok())
            .map(Vec::as_slice)
            .unwrap_or_default();
        palette_entries(state, tracks, cx)
    }

    fn confirm_selected(&self, cx: &mut App) {
        let entries = self.entries(cx);
        let groups: Vec<Vec<Entry>> = entries
            .chunk_by(|left, right| left.group == right.group)
            .map(|slice| slice.to_vec())
            .collect();
        let target = self
            .command
            .read(cx)
            .selected_index()
            .and_then(|idx| groups.get(idx.section).and_then(|g| g.get(idx.row)))
            .or_else(|| entries.iter().find(|entry| !entry.disabled));
        if let Some(entry) = target
            && !entry.disabled
        {
            run_kind(&entry.kind, &self.state, cx);
        }
    }
}

fn run_kind(kind: &EntryKind, state: &Entity<WorkbenchState>, cx: &mut App) {
    state.update(cx, |state, cx| {
        match kind {
            EntryKind::Worklist(id) => state.select_worklist(*id, cx),
            EntryKind::Track(id) => {
                let worklist_id = state.active_worklist_id();
                let queue_query = LibraryQuery {
                    view: if worklist_id.is_some() {
                        None
                    } else {
                        Some(LibraryView::All)
                    },
                    worklist_id,
                    ..LibraryQuery::default()
                };
                state.play_or_toggle_track(*id, Some(queue_query), cx);
            }
            EntryKind::Menu(action) => state.apply_menu_action(*action, cx),
            EntryKind::Settings(tab) => state.open_settings(*tab, cx),
            EntryKind::OpenPlugin(entry_id) => {
                let _ = state.open_entry_in_tool_window(entry_id, cx);
            }
            EntryKind::PluginCommand { plugin, command } => {
                state.run_plugin_command(plugin, command, state.selection_invocation(), None, cx);
            }
            EntryKind::FocusTab(id) => state.focus_existing_tab(id.clone(), cx),
        }
        state.close_command_center(cx);
    });
}

#[derive(Clone)]
enum EntryKind {
    Worklist(i64),
    Track(i64),
    Menu(MenuAction),
    Settings(SettingsTab),
    OpenPlugin(&'static str),
    PluginCommand {
        plugin: &'static str,
        command: &'static str,
    },
    FocusTab(String),
}

#[derive(Clone)]
struct Entry {
    id: SharedString,
    group: String,
    label: String,
    hint: Option<String>,
    keywords: Option<String>,
    icon: IconName,
    kind: EntryKind,
    disabled: bool,
}

fn track_search_key(state: &WorkbenchState) -> Option<(Option<i64>, String, u64)> {
    if !state.command_center_open() || !state.allows_modal(Modal::CommandCenter) {
        return None;
    }
    let text = state.command_center_query().trim();
    if text.is_empty() || state.command_center_mode() != CommandCenterMode::Search {
        return None;
    }
    Some((
        state.active_worklist_id(),
        text.to_owned(),
        state.library_revision(),
    ))
}

fn palette_entries(state: &WorkbenchState, tracks: &[TrackRow], cx: &App) -> Vec<Entry> {
    let query = state.command_center_query();
    let command_mode = state.command_center_mode() == CommandCenterMode::Command
        || query.trim_start().starts_with('>');
    let filter = if command_mode {
        query.trim().trim_start_matches('>').trim()
    } else {
        query.trim()
    };
    let needle = filter.to_lowercase();
    let mut commands = command_rows(state, cx);
    if !needle.is_empty() {
        commands.retain(|row| row.search.contains(&needle));
    } else if !command_mode {
        commands.truncate(8);
    }
    let to_entry = |(index, row): (usize, CommandRow)| Entry {
        id: SharedString::from(format!("command-item-{index}")),
        group: row.group,
        label: row.label,
        keywords: Some(row.search),
        hint: row.hint,
        icon: row.icon,
        kind: row.kind,
        disabled: row.disabled,
    };
    if command_mode {
        return commands.into_iter().enumerate().map(to_entry).collect();
    }
    let mut items = Vec::new();
    let group = state.t("shell.command.groupTracks");
    for row in tracks {
        let title = row
            .title
            .clone()
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| state.t("library.table.untitled"));
        let hint = row
            .artist
            .clone()
            .filter(|artist| !artist.is_empty())
            .unwrap_or_else(|| state.t("library.table.unknownArtist"));
        items.push(Entry {
            id: SharedString::from(format!("command-track-{}", row.id)),
            group: group.clone(),
            label: title,
            keywords: None,
            hint: Some(hint),
            icon: IconName::Disc3,
            kind: EntryKind::Track(row.id),
            disabled: false,
        });
    }
    let worklist_group = state.t("shell.command.groupWorklists");
    let active = state.active_worklist_id();
    for worklist in state.worklists() {
        if needle.is_empty() || worklist.name.to_lowercase().contains(&needle) {
            let hint =
                (active == Some(worklist.id)).then(|| state.t("shell.command.activeWorklist"));
            items.push(Entry {
                id: SharedString::from(format!("command-worklist-{}", worklist.id)),
                group: worklist_group.clone(),
                label: worklist.name.clone(),
                keywords: None,
                hint,
                icon: IconName::ListMusic,
                kind: EntryKind::Worklist(worklist.id),
                disabled: false,
            });
        }
    }
    let tab_group = state.t("shell.dock.allTabs");
    let mut tabs = state
        .workspace()
        .tabs
        .values()
        .chain(state.tool_windows().values().map(|tw| &tw.tab))
        .collect::<Vec<_>>();
    tabs.sort_by_key(|left| state.tab_title(left, cx));
    for tab in tabs {
        let label = state.tab_title(tab, cx);
        if needle.is_empty() || label.to_lowercase().contains(&needle) {
            let id = tab.id.clone();
            items.push(Entry {
                id: SharedString::from(format!("command-tab-{id}")),
                group: tab_group.clone(),
                label,
                keywords: None,
                hint: None,
                icon: tab_icon(tab, cx),
                kind: EntryKind::FocusTab(id),
                disabled: false,
            });
        }
    }
    items.extend(commands.into_iter().enumerate().map(to_entry));
    items
}

struct CommandRow {
    label: String,
    search: String,
    group: String,
    hint: Option<String>,
    icon: IconName,
    kind: EntryKind,
    disabled: bool,
}

fn command_rows(state: &WorkbenchState, cx: &App) -> Vec<CommandRow> {
    let mac = state.app().app_capabilities().platform == rv_core::SupportedPlatform::Darwin;
    let shortcut = |key: &str| format!("{}-{key}", if mac { "cmd" } else { "ctrl" });
    let plain = |key: &str, group: &str, icon: IconName, kind: EntryKind, hint: Option<String>| {
        let label = state.t(key);
        let english = rv_i18n::t(rv_core::Locale::EnUs, key);
        CommandRow {
            search: format!("{label} {english}").to_lowercase(),
            label,
            group: group.to_owned(),
            hint,
            icon,
            kind,
            disabled: false,
        }
    };
    let worklists = state.t("shell.command.groupWorklistActions");
    let panels = state.t("shell.command.groupPanelsDialogs");
    let option_row =
        |template_key: &str, var: &str, val_key: &str, icon: IconName, action: MenuAction| {
            let value = state.t(val_key);
            let label = state.t_args(template_key, &[(var, value.as_str())]);
            let english_val = rv_i18n::t(rv_core::Locale::EnUs, val_key);
            let english =
                rv_i18n::t_args(rv_core::Locale::EnUs, template_key, &[(var, english_val)]);
            CommandRow {
                search: format!("{label} {english}").to_lowercase(),
                label,
                group: panels.clone(),
                hint: None,
                icon,
                kind: EntryKind::Menu(action),
                disabled: false,
            }
        };
    let registry = PluginRegistry::global(cx);
    let selected_len = state.selected_track_ids().len();
    let group_for = |category| match category {
        PluginCategory::Edit | PluginCategory::Tool => &worklists,
        PluginCategory::View | PluginCategory::Analyze | PluginCategory::Ai => &panels,
    };
    let launcher_rows = registry.all_launchers().into_iter().filter_map(|entry| {
        let manifest = entry.manifest();
        let launcher = manifest.launcher.as_ref()?;
        // Avoid duplicating an identical entry when a visible command owns the same command label
        // (such as transcode's `add` command carrying the `Cmd+T` / `Ctrl+T` shortcut badge).
        if manifest
            .commands
            .iter()
            .any(|command| !command.hidden && command.label_key == launcher.command_label_key)
        {
            return None;
        }
        let mut row = plain(
            launcher.command_label_key,
            group_for(manifest.category),
            manifest.icon,
            EntryKind::OpenPlugin(manifest.id),
            None,
        );
        for keyword in launcher.keywords {
            row.search.push(' ');
            row.search.push_str(&keyword.to_lowercase());
        }
        Some(row)
    });
    let command_plugin_rows = registry
        .commands()
        .into_iter()
        .filter(|(_, command)| !command.hidden)
        .filter_map(|(plugin, command)| {
            let manifest = registry.entry(plugin)?.manifest();
            let mut row = plain(
                command.label_key,
                group_for(manifest.category),
                manifest.icon,
                EntryKind::PluginCommand {
                    plugin,
                    command: command.id,
                },
                command
                    .shortcuts
                    .first()
                    .map(|shortcut| if mac { shortcut.mac } else { shortcut.other }.to_owned()),
            );
            for keyword in command.keywords {
                row.search.push(' ');
                row.search.push_str(&keyword.to_lowercase());
            }
            row.disabled = !command.selection.matches(selected_len);
            Some(row)
        });
    let (mut rows, panel_commands): (Vec<_>, Vec<_>) = launcher_rows
        .chain(command_plugin_rows)
        .partition(|row| row.group == worklists);
    for (key, icon, action) in [
        (
            "shell.worklists.action.newList",
            IconName::Plus,
            MenuAction::WorklistNew,
        ),
        (
            "shell.command.addFolder",
            IconName::FolderPlus,
            MenuAction::ImportFolder,
        ),
        (
            "shell.command.addFiles",
            IconName::Music,
            MenuAction::ImportFiles,
        ),
    ] {
        rows.push(plain(key, &worklists, icon, EntryKind::Menu(action), None));
    }
    rows.extend(panel_commands);
    for (key, icon, kind, hint) in [
        (
            "shell.layout.editLayout",
            IconName::Pencil,
            EntryKind::Menu(MenuAction::ViewToggleEditLayout),
            None,
        ),
        (
            "shell.layout.welcomeWalkthrough",
            IconName::Sparkles,
            EntryKind::Menu(MenuAction::HelpWelcomeWalkthrough),
            None,
        ),
        (
            "shell.statusFooter.configureDsp",
            IconName::SlidersHorizontal,
            EntryKind::Menu(MenuAction::AudioDspWindow),
            Some(shortcut("d")),
        ),
        (
            "shell.command.settingsGeneral",
            IconName::Settings,
            EntryKind::Menu(MenuAction::SettingsGeneral),
            Some(shortcut(",")),
        ),
        (
            "settings.nav.appearance",
            IconName::Sun,
            EntryKind::Settings(SettingsTab::Appearance),
            None,
        ),
        (
            "settings.nav.playbackControl",
            IconName::Play,
            EntryKind::Settings(SettingsTab::PlaybackControl),
            None,
        ),
        (
            "settings.nav.decoding",
            IconName::Disc3,
            EntryKind::Settings(SettingsTab::Decoding),
            None,
        ),
        (
            "settings.nav.outputDevices",
            IconName::Volume2,
            EntryKind::Settings(SettingsTab::OutputDevice),
            None,
        ),
        (
            "settings.nav.proxy",
            IconName::Globe,
            EntryKind::Settings(SettingsTab::Proxy),
            None,
        ),
        (
            "shell.command.settingsAbout",
            IconName::Info,
            EntryKind::Menu(MenuAction::SettingsAbout),
            None,
        ),
    ] {
        rows.push(plain(key, &panels, icon, kind, hint));
    }
    let settings = state.t("settings.title");
    let english_settings = rv_i18n::t(rv_core::Locale::EnUs, "settings.title");
    for module in registry.settings_modules() {
        let module_id = module.id();
        let name = state.t(module.name_key());
        let english_name = rv_i18n::t(rv_core::Locale::EnUs, module.name_key());
        for page in module.settings_pages() {
            let label = format!("{name} › {}", state.t(page.label_key));
            let english_page = rv_i18n::t(rv_core::Locale::EnUs, page.label_key);
            rows.push(CommandRow {
                search: format!(
                    "{label} {english_name} › {english_page} {settings} {english_settings}"
                )
                .to_lowercase(),
                label,
                group: panels.clone(),
                hint: None,
                icon: page.icon,
                kind: EntryKind::Settings(SettingsTab::Plugin {
                    plugin: module_id,
                    page: page.id,
                }),
                disabled: false,
            });
        }
    }
    for (val_key, action) in [
        ("shell.theme.system", MenuAction::ViewThemeSystem),
        ("shell.theme.light", MenuAction::ViewThemeLight),
        ("shell.theme.dark", MenuAction::ViewThemeDark),
    ] {
        rows.push(option_row(
            "shell.command.themeOption",
            "theme",
            val_key,
            IconName::Sparkles,
            action,
        ));
    }
    for (val_key, action) in [
        ("player.mode.sequential", MenuAction::PlaybackModeSequential),
        ("player.mode.repeatAll", MenuAction::PlaybackModeRepeatAll),
        ("player.mode.repeatOne", MenuAction::PlaybackModeRepeatOne),
        ("player.mode.shuffle", MenuAction::PlaybackModeShuffle),
    ] {
        rows.push(option_row(
            "shell.command.playbackModeOption",
            "mode",
            val_key,
            IconName::Play,
            action,
        ));
    }
    let current = state.locale();
    for (locale, action) in [
        (rv_core::Locale::EnUs, MenuAction::ViewLocaleEnUS),
        (rv_core::Locale::ZhHans, MenuAction::ViewLocaleZhHans),
        (rv_core::Locale::ZhHantHk, MenuAction::ViewLocaleZhHantHK),
        (rv_core::Locale::ZhHantTw, MenuAction::ViewLocaleZhHantTW),
        (rv_core::Locale::Ja, MenuAction::ViewLocaleJa),
        (rv_core::Locale::Ko, MenuAction::ViewLocaleKo),
        (rv_core::Locale::Ar, MenuAction::ViewLocaleAr),
        (rv_core::Locale::Es, MenuAction::ViewLocaleEs),
        (rv_core::Locale::Fr, MenuAction::ViewLocaleFr),
        (rv_core::Locale::Ru, MenuAction::ViewLocaleRu),
    ] {
        if locale == current {
            continue;
        }
        let name = locale.display_name();
        let label = state.t_args("shell.command.languageOption", &[("language", name)]);
        let english = rv_i18n::t_args(
            rv_core::Locale::EnUs,
            "shell.command.languageOption",
            &[("language", name)],
        );
        rows.push(CommandRow {
            search: format!("{label} {english} {name}").to_lowercase(),
            label,
            group: panels.clone(),
            hint: None,
            icon: IconName::Tag,
            kind: EntryKind::Menu(action),
            disabled: false,
        });
    }
    let mut reset_row = plain(
        "shell.view.resetLayout",
        &panels,
        IconName::RotateCcw,
        EntryKind::Menu(MenuAction::ViewResetLayout),
        None,
    );
    reset_row.disabled = !state.is_editing_layout();
    rows.push(reset_row);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn batch_b_command_sections_are_contiguous_without_duplicate_headers(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let app = std::sync::Arc::new(
            rv_app::AppService::open(rv_app::AppServiceConfig::in_memory_for_testing(dir.path()))
                .unwrap(),
        );
        app.set_settings(rv_core::SettingsPatch {
            workspace: Some(Some(rv_core::WorkspaceState::default())),
            ..Default::default()
        })
        .unwrap();
        let state = cx.update(|cx| {
            rv_components::init(cx);
            cx.new(|cx| WorkbenchState::new(app, runtime.handle().clone(), cx))
        });
        cx.on_quit(move || {
            drop(runtime);
            drop(dir);
        });
        for locale in [rv_core::Locale::EnUs, rv_core::Locale::ZhHans] {
            cx.update(|cx| {
                state.update(cx, |state, cx| {
                    state.set_locale(locale, cx);
                    state.open_command_center(CommandCenterMode::Command, cx);
                    state.set_command_center_query(">".into(), cx);
                });
                let entries = palette_entries(state.read(cx), &[], cx);
                // Render emits a header at each group transition.
                let mut headings = entries
                    .iter()
                    .map(|entry| entry.group.clone())
                    .collect::<Vec<_>>();
                headings.dedup();
                let unique = headings.iter().collect::<std::collections::HashSet<_>>();
                assert_eq!(
                    headings.len(),
                    unique.len(),
                    "{locale}: duplicate section headers: {headings:?}"
                );
                assert_eq!(
                    headings[0],
                    rv_i18n::t(locale, "shell.command.groupWorklistActions")
                );
                let cover = entries
                    .iter()
                    .position(|entry| {
                        matches!(entry.kind, EntryKind::OpenPlugin("cover-viewer.live"))
                    })
                    .unwrap();
                assert_eq!(
                    entries[cover - 3].label,
                    rv_i18n::t(locale, "shell.command.addFiles")
                );
                assert!(matches!(
                    entries[cover - 2].kind,
                    EntryKind::OpenPlugin("library")
                ));
                assert!(matches!(
                    entries[cover - 1].kind,
                    EntryKind::OpenPlugin("player")
                ));
                assert_eq!(
                    entries[cover].label,
                    rv_i18n::t(locale, "coverViewer.command.open")
                );
                assert!(matches!(
                    entries[cover + 1].kind,
                    EntryKind::OpenPlugin("lyrics.live")
                ));
                assert!(matches!(
                    entries[cover + 2].kind,
                    EntryKind::OpenPlugin("peak-meter")
                ));
                assert!(matches!(
                    entries[cover + 3].kind,
                    EntryKind::OpenPlugin("spectrum")
                ));
                assert!(matches!(
                    entries[cover + 4].kind,
                    EntryKind::OpenPlugin("oscilloscope")
                ));
                assert!(matches!(
                    entries[cover + 5].kind,
                    EntryKind::OpenPlugin("spectrogram.live")
                ));
                assert!(matches!(
                    entries[cover + 6].kind,
                    EntryKind::OpenPlugin("forensics.inspector")
                ));
                assert!(matches!(
                    entries[cover + 7].kind,
                    EntryKind::OpenPlugin("chat")
                ));
                assert!(matches!(
                    entries[cover + 8].kind,
                    EntryKind::PluginCommand {
                        plugin: "cover-viewer.track",
                        command: "view"
                    }
                ));
                assert!(matches!(
                    entries[cover + 9].kind,
                    EntryKind::PluginCommand {
                        plugin: "spectrogram.track",
                        command: "inspect"
                    }
                ));
                assert!(matches!(
                    entries[cover + 10].kind,
                    EntryKind::PluginCommand {
                        plugin: "forensics.inspector",
                        command: "audit"
                    }
                ));
                assert_eq!(
                    entries[cover + 11].label,
                    rv_i18n::t(locale, "shell.layout.editLayout")
                );
                assert_eq!(entries[cover + 11].hint, None);
                assert!(
                    entries
                        .iter()
                        .any(|entry| matches!(entry.kind, EntryKind::OpenPlugin("dsp.studio")))
                );
                // Review Focus #5: Command Center disables SelectionScope commands based on selection len.
                let track_cmd_disabled = |entries: &[Entry], plugin_id: &str, cmd_id: &str| {
                    entries
                        .iter()
                        .find(|entry| {
                            matches!(
                                entry.kind,
                                EntryKind::PluginCommand { plugin, command }
                                    if plugin == plugin_id && command == cmd_id
                            )
                        })
                        .map(|entry| entry.disabled)
                };
                assert_eq!(
                    track_cmd_disabled(&entries, "lyrics.track", "edit"),
                    Some(true)
                );
                assert_eq!(
                    track_cmd_disabled(&entries, "properties", "edit"),
                    Some(true)
                );
                assert_eq!(
                    track_cmd_disabled(&entries, "transcode.dispatch", "add"),
                    Some(true)
                );
                state.update(cx, |state, cx| {
                    state.select_tracks(vec![101], cx);
                });
                let one = palette_entries(state.read(cx), &[], cx);
                assert_eq!(
                    track_cmd_disabled(&one, "lyrics.track", "edit"),
                    Some(false)
                );
                assert_eq!(track_cmd_disabled(&one, "properties", "edit"), Some(false));
                assert_eq!(
                    track_cmd_disabled(&one, "transcode.dispatch", "add"),
                    Some(false)
                );
                state.update(cx, |state, cx| {
                    state.select_tracks(vec![101, 102], cx);
                });
                let many = palette_entries(state.read(cx), &[], cx);
                assert_eq!(
                    track_cmd_disabled(&many, "lyrics.track", "edit"),
                    Some(true)
                );
                assert_eq!(track_cmd_disabled(&many, "properties", "edit"), Some(false));
                assert_eq!(
                    track_cmd_disabled(&many, "cover-viewer.track", "view"),
                    Some(false)
                );
                assert_eq!(
                    track_cmd_disabled(&many, "spectrogram.track", "inspect"),
                    Some(false)
                );
                state.update(cx, |state, cx| {
                    state.select_tracks(Vec::new(), cx);
                });
            });
        }
    }
}
