//! Grok × ChatGPT unified `ChatComposerBar`, inner context chips, `/` `MonoCommand`, and `+` menu.

use std::{cell::Cell, rc::Rc};

use gpui_kit::assets::IconName;
use gpui_kit::base::input::{Enter, IndentInline, InputEvent, MoveDown, MoveUp, OutdentInline};
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    A11ySubtreeBuilder, Anchor, AnyElement, App, AvailableSpace, Bounds, Element, ElementId,
    Focusable, GlobalElementId, InspectorElementId, IntoElement, LayoutId, MouseButton, Pixels,
    Role, SharedString, TextAlign, Window, accesskit, canvas, div, px, size,
};
use rv_components::anchored_popover::PopoverBackdrop;
use rv_components::{
    AnchoredPopover, BadgeVariant, ChatComposerActionState, ChatComposerBar, ChatContextChip,
    CommandState, ControlSize, MonoButton, MonoButtonVariant, MonoCommand, MonoCommandGroup,
    MonoCommandItem, MonoPopupMenuItem, MonoTextarea, SurfaceCard, is_ime_composing,
};
use rv_ui_kit::theme::metrics;

use super::ChatView;
use super::input_events::{SlashCommandKind, SlashEntry};
use super::model_effort::render_model_effort;

const PLUS_MENU_MIN_W: gpui_kit::Pixels = px(208.);
const SLASH_PICKER_MAX_HEIGHT: gpui_kit::Pixels = px(320.);

pub(crate) fn render_composer(
    pane: &ChatView,
    window: &mut Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let streaming = pane.is_streaming();
    let focused = pane.composer.read(cx).focus_handle(cx).is_focused(window);
    let slash_open = pane.skill_popup_open();
    let picker_anchor = Rc::new(Cell::new(None));

    let action_state = if streaming {
        ChatComposerActionState::StreamingStop
    } else if pane.can_send() {
        ChatComposerActionState::ReadyToSend
    } else {
        ChatComposerActionState::Disabled
    };
    let action_id = if streaming {
        "chat-stop-btn"
    } else {
        "chat-send-btn"
    };

    let chips = build_inner_chips(pane, cx);
    let editor = composer_editor(pane, window, cx, picker_anchor.clone());
    let attach = plus_menu(pane, cx);
    let model = render_model_effort(pane, window, cx);

    let bar = ChatComposerBar::new("chat-composer-pill", theme)
        .focused(focused)
        .aria_label(pane.t(cx, "agent.composer.label"))
        .chips(chips)
        .editor(editor)
        .attach_slot(attach)
        .model_selector(model)
        .action_id(action_id)
        .action_state(action_state)
        .send_label(pane.t(cx, "agent.composer.send"))
        .stop_label(pane.t(cx, "agent.composer.stop"))
        .on_send(cx.listener(|pane, _, _, cx| pane.submit_composer(cx)))
        .on_stop(cx.listener(|pane, _, _, cx| {
            if pane.can_stop() {
                pane.stop_run(cx);
            }
        }));

    div()
        .id("chat-composer")
        .test_support()
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .key_context("Input")
        .capture_action(cx.listener(|pane, _: &Enter, window, cx| {
            if pane.composer.read(cx).focus_handle(cx).is_focused(window)
                && (is_ime_composing(&pane.composer, cx)
                    || pane
                        .composer_ime
                        .intercept_enter(cx.background_executor().now()))
            {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(|pane, _: &MoveUp, window, cx| {
            handle_slash_nav(pane, -1, window, cx);
        }))
        .capture_action(cx.listener(|pane, _: &MoveDown, window, cx| {
            handle_slash_nav(pane, 1, window, cx);
        }))
        .capture_action(cx.listener(|pane, _: &IndentInline, window, cx| {
            if pane.composer.read(cx).focus_handle(cx).is_focused(window) {
                if is_ime_composing(&pane.composer, cx) {
                    cx.stop_propagation();
                    return;
                }
                if pane.skill_popup_open() && !pane.busy_action {
                    let entries = pane.filtered_slash_entries(cx);
                    let idx = pane.skill_cursor.min(entries.len().saturating_sub(1));
                    if let Some(entry) = entries.get(idx).cloned() {
                        pane.execute_slash_entry(entry, cx);
                        cx.stop_propagation();
                        return;
                    }
                }
                window.focus_next(cx);
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(|pane, _: &OutdentInline, window, cx| {
            if pane.composer.read(cx).focus_handle(cx).is_focused(window) {
                window.focus_prev(cx);
                cx.stop_propagation();
            }
        }))
        .child(queued_list(pane, cx))
        .child(
            div()
                .id("chat-composer-slash-editor")
                .test_support()
                .relative()
                .w_full()
                .when(slash_open, |this| {
                    let anchor = picker_anchor;
                    this.child(
                        canvas(
                            move |bounds, _, _| anchor.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                })
                .child(bar),
        )
        .into_any_element()
}

fn build_inner_chips(pane: &ChatView, cx: &mut Context<ChatView>) -> Vec<ChatContextChip> {
    let theme = pane.theme(cx);
    let mut chips = Vec::new();

    if pane.attach_selected_tracks {
        let count = pane.selected_track_count(cx);
        if count > 0 {
            let label = if count == 1 {
                pane.t(cx, "agent.composer.selectionCountOne")
            } else {
                pane.t_args(
                    cx,
                    "agent.composer.selectionCount",
                    &[("count", &count.to_string())],
                )
            };
            let remove_label = pane.t_args(cx, "agent.chip.remove", &[("name", &label)]);
            chips.push(
                ChatContextChip::new("chat-tracks-chip", label, theme)
                    .icon(IconName::Music)
                    .on_remove(
                        "chat-tracks-chip-remove",
                        remove_label,
                        cx.listener(|pane, _, _, cx| pane.clear_track_attachment(cx)),
                    ),
            );
        }
    }

    if pane.attach_playing_track {
        let title = pane
            .host
            .services()
            .active_track_id(cx)
            .and_then(|id| pane.host.services().cached_track_title(id, cx))
            .unwrap_or_else(|| "—".to_owned());
        let label = pane.t_args(cx, "agent.chip.playingTrack", &[("title", &title)]);
        let remove_label = pane.t_args(cx, "agent.chip.remove", &[("name", &label)]);
        chips.push(
            ChatContextChip::new("chat-playing-chip", label, theme)
                .icon(IconName::Disc)
                .on_remove(
                    "chat-playing-chip-remove",
                    remove_label,
                    cx.listener(|pane, _, _, cx| pane.clear_playing_attachment(cx)),
                ),
        );
    }

    if pane.attach_worklist_summary {
        let name = pane
            .host
            .services()
            .active_worklist_id(cx)
            .and_then(|id| pane.worklist_label(id, cx))
            .unwrap_or_else(|| "—".to_owned());
        let label = pane.t_args(cx, "agent.chip.worklist", &[("name", &name)]);
        let remove_label = pane.t_args(cx, "agent.chip.remove", &[("name", &label)]);
        chips.push(
            ChatContextChip::new("chat-worklist-chip", label, theme)
                .icon(IconName::ListMusic)
                .on_remove(
                    "chat-worklist-chip-remove",
                    remove_label,
                    cx.listener(|pane, _, _, cx| pane.clear_worklist_attachment(cx)),
                ),
        );
    }

    for (index, file) in pane.attached_files.iter().enumerate() {
        let remove_label = pane.t_args(cx, "agent.chip.remove", &[("name", &file.name)]);
        let icon = if file.is_image {
            IconName::Image
        } else {
            IconName::FileText
        };
        chips.push(
            ChatContextChip::new(format!("chat-file-chip-{index}"), file.name.clone(), theme)
                .icon(icon)
                .on_remove(
                    format!("chat-file-chip-remove-{index}"),
                    remove_label,
                    cx.listener(move |pane, _, _, cx| pane.remove_attached_file(index, cx)),
                ),
        );
    }

    for skill in pane.chat.attached_skills.clone() {
        let remove_name = skill.clone();
        let label = format!("/{skill}");
        let remove_aria = pane.t_args(
            cx,
            "agent.composer.skillRemove",
            &[("name", remove_name.as_str())],
        );
        chips.push(
            ChatContextChip::new(format!("chat-skill-pill-{skill}"), label, theme)
                .icon(IconName::Sparkles)
                .variant(BadgeVariant::Cue)
                .on_remove(
                    format!("chat-skill-remove-{skill}"),
                    remove_aria,
                    cx.listener(move |pane, _, _, cx| pane.remove_skill(&remove_name, cx)),
                ),
        );
    }

    chips
}

fn plus_menu(pane: &ChatView, cx: &mut Context<ChatView>) -> AnyElement {
    let theme = pane.theme(cx);
    let plus_aria = pane.t(cx, "agent.composer.plusAria");
    let count = pane.selected_track_count(cx);
    let selected_label = if count > 0 {
        format!("{} ({count})", pane.t(cx, "agent.plus.attachSelected"))
    } else {
        pane.t(cx, "agent.plus.attachSelected")
    };
    let playing_label = pane.t(cx, "agent.plus.attachPlaying");
    let worklist_label = pane.t(cx, "agent.plus.attachWorklist");
    let file_label = pane.t(cx, "agent.plus.attachFile");

    let tracks_checked = pane.attach_selected_tracks;
    let playing_checked = pane.attach_playing_track;
    let worklist_checked = pane.attach_worklist_summary;
    let pane_entity = cx.entity();

    MonoButton::icon_only("chat-plus-trigger", IconName::Plus, plus_aria)
        .variant(MonoButtonVariant::Secondary)
        .size(ControlSize::Default)
        .build(&theme, cx)
        .rounded(metrics::RADIUS_MD)
        .track_focus(&pane.plus_focus)
        .disabled(pane.busy_action)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
            let for_tracks = pane_entity.clone();
            let for_playing = pane_entity.clone();
            let for_worklist = pane_entity.clone();
            let for_file = pane_entity.clone();
            menu.min_w(PLUS_MENU_MIN_W)
                .item(
                    MonoPopupMenuItem::new("chat-plus-tracks", selected_label.clone(), theme)
                        .icon(IconName::Music)
                        .checked(tracks_checked)
                        .disabled(count == 0)
                        .on_click(move |_, window, cx| {
                            for_tracks.update(cx, |pane, cx| pane.toggle_attach_tracks(window, cx));
                        }),
                )
                .item(
                    MonoPopupMenuItem::new("chat-plus-playing", playing_label.clone(), theme)
                        .icon(IconName::Disc)
                        .checked(playing_checked)
                        .on_click(move |_, _, cx| {
                            for_playing.update(cx, |pane, cx| pane.toggle_attach_playing(cx));
                        }),
                )
                .item(
                    MonoPopupMenuItem::new("chat-plus-worklist", worklist_label.clone(), theme)
                        .icon(IconName::ListMusic)
                        .checked(worklist_checked)
                        .on_click(move |_, _, cx| {
                            for_worklist.update(cx, |pane, cx| pane.toggle_attach_worklist(cx));
                        }),
                )
                .separator()
                .item(
                    MonoPopupMenuItem::new("chat-plus-file", file_label.clone(), theme)
                        .icon(IconName::Paperclip)
                        .on_click(move |_, _, cx| {
                            for_file.update(cx, |pane, cx| pane.pick_attachment_files(cx));
                        }),
                )
        })
        .into_any_element()
}

fn composer_editor(
    pane: &ChatView,
    window: &mut Window,
    cx: &mut Context<ChatView>,
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let placeholder = pane.t(cx, "agent.composer.placeholderGlobal");
    let label = pane.t(cx, "agent.composer.label");
    if !pane.skill_popup_open() {
        pane.composer.update(cx, |input, cx| {
            input.set_disabled(pane.busy_action, cx);
            input.set_accessibility(
                gpui_kit::base::input::InputAccessibility::new(None)
                    .with_accessibility_id(Some("chat-composer-editor".into()))
                    .with_label(Some(label.into()))
                    .with_placeholder(Some(placeholder.into())),
            );
        });
        return MonoTextarea::unframed(&pane.composer, &theme, cx).into_any_element();
    }

    let entries = pane.filtered_slash_entries(cx);
    let skills = pane.filtered_skills();
    let cursor = pane.skill_cursor.min(entries.len().saturating_sub(1));
    let active_option = Rc::new(Cell::new(None));
    let picker = slash_command_popover(
        pane,
        &entries,
        &skills,
        window,
        cx,
        active_option.clone(),
        anchor,
    );
    let active_desc = entries.get(cursor).map(|entry| match entry {
        SlashEntry::Command { slash, .. } => (*slash).to_owned(),
        SlashEntry::Skill(skill) => skill.name.clone(),
    });
    let editor = pane.composer.update(cx, |input, cx| {
        input.set_disabled(pane.busy_action, cx);
        input.set_accessibility(
            gpui_kit::base::input::InputAccessibility::new(Some(Role::EditableComboBox))
                .with_accessibility_id(Some("chat-composer-editor".into()))
                .with_label(Some(label.into()))
                .with_placeholder(Some(placeholder.into())),
        );
        ComboboxEditor {
            editor: input.render(window, cx).into_element(),
            picker,
            active_option,
            description: active_desc,
        }
        .into_any_element()
    });
    div()
        .w_full()
        .text_size(metrics::FONT_SIZE_MD)
        .p(metrics::SPACE_0)
        .line_height(metrics::LINE_HEIGHT_MD)
        .text_align(if gpui_kit::base::LayoutDirection::global(cx).is_rtl() {
            TextAlign::Right
        } else {
            TextAlign::Left
        })
        .child(editor)
        .into_any_element()
}

struct ComboboxEditor<E> {
    editor: E,
    picker: AnyElement,
    active_option: Rc<Cell<Option<accesskit::NodeId>>>,
    description: Option<String>,
}

impl<E: Element> Element for ComboboxEditor<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some("chat-composer-editor".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.editor.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.editor.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = self
            .editor
            .prepaint(id, inspector, bounds, layout, window, cx);
        self.picker.prepaint_as_root(
            bounds.origin,
            size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::Definite(bounds.size.height),
            ),
            window,
            cx,
        );
        #[cfg(any(test, feature = "test-support"))]
        super::test_support::record_slash_editor(
            self.a11y_role().unwrap_or(Role::EditableComboBox),
            |node| {
                self.write_a11y_info(node);
                self.write_active_descendant(node);
            },
        );
        state
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.editor
            .paint(id, inspector, bounds, layout, state, window, cx);
        self.picker.paint(window, cx);
    }

    fn a11y_role(&self) -> Option<Role> {
        self.editor.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.editor.write_a11y_info(node);
        node.set_expanded(true);
        if let Some(description) = &self.description {
            node.set_description(description.as_str());
        }
    }

    fn a11y_synthetic_children(
        &mut self,
        state: &mut Self::PrepaintState,
        builder: &mut A11ySubtreeBuilder,
    ) {
        self.editor.a11y_synthetic_children(state, builder);
        self.write_active_descendant(builder.parent_node());
    }
}

impl<E> ComboboxEditor<E> {
    fn write_active_descendant(&self, node: &mut accesskit::Node) {
        if let Some(id) = self.active_option.get() {
            node.set_active_descendant(id);
        }
    }
}

fn handle_slash_nav(
    pane: &mut ChatView,
    delta: isize,
    window: &mut Window,
    cx: &mut Context<ChatView>,
) {
    if !pane.composer.read(cx).focus_handle(cx).is_focused(window) {
        return;
    }
    if is_ime_composing(&pane.composer, cx) {
        return;
    }
    if !pane.skill_popup_open() || pane.busy_action {
        return;
    }
    if !pane.filtered_slash_entries(cx).is_empty() {
        pane.move_skill_cursor(delta, cx);
        cx.stop_propagation();
    }
}

fn slash_command_popover(
    pane: &ChatView,
    entries: &[SlashEntry],
    skills_only: &[rv_core::SkillSummary],
    window: &mut Window,
    cx: &mut Context<ChatView>,
    active_option: Rc<Cell<Option<accesskit::NodeId>>>,
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let width = pane.clamped_popover_width(300.0, 16.0, window, cx);
    let cursor = pane.skill_cursor.min(entries.len().saturating_sub(1));
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = (&active_option, skills_only);

    let command_state = window.use_keyed_state("chat-slash-command-state", cx, |window, cx| {
        CommandState::new(window, cx)
    });

    let pop = AnchoredPopover::new("chat-skill-popover", theme)
        .backdrop(PopoverBackdrop::None)
        .open(true)
        .auto_focus(false)
        .trap_tab(false)
        .restore_focus_on_close(false)
        .close_on_escape(false)
        .close_on_outside_press(true)
        .ignore_anchor_outside_press(true)
        .on_close({
            let view = cx.entity();
            move |_, cx| {
                view.update(cx, |pane, cx| pane.dismiss_skill_picker(cx));
            }
        })
        .prefer_above(true)
        .max_height(SLASH_PICKER_MAX_HEIGHT)
        .scrollable(true)
        .scroll_handle(pane.skill_scroll.clone())
        .w(px(width))
        .role(Role::ListBox)
        .accessibility_label(pane.t(cx, "agent.composer.slashLabel"))
        .resolve_anchor(move |fallback| anchor.get().unwrap_or(fallback));

    let mut cmd_group = MonoCommandGroup::new().label(pane.t(cx, "agent.slash.groupCommands"));
    let mut skill_group = MonoCommandGroup::new().label(pane.t(cx, "agent.slash.groupSkills"));
    let mut cmd_actions: Vec<SlashCommandKind> = Vec::new();
    let mut skill_actions: Vec<String> = Vec::new();
    let mut active_path = None;

    for (index, entry) in entries.iter().enumerate() {
        let is_cursor = index == cursor;
        match entry {
            SlashEntry::Command {
                kind,
                slash,
                description,
            } => {
                let id_suffix = match *kind {
                    SlashCommandKind::Compact => "compact",
                    SlashCommandKind::New => "new",
                    SlashCommandKind::Undo => "undo",
                    SlashCommandKind::Clear => "clear",
                };
                let item_label = if description.is_empty() {
                    (*slash).to_owned()
                } else {
                    format!("{slash} — {description}")
                };
                if is_cursor {
                    active_path =
                        Some(gpui_kit::base::IndexPath::new(cmd_actions.len()).section(0));
                }
                cmd_actions.push(*kind);
                cmd_group = cmd_group.item(MonoCommandItem::new(
                    format!("chat-slash-cmd-{id_suffix}"),
                    item_label,
                ));
            }
            SlashEntry::Skill(skill) => {
                let item_label = if skill.description.is_empty() {
                    skill.name.clone()
                } else {
                    format!("{} — {}", skill.name, skill.description)
                };
                let display_name = format!("/{}", skill.name);
                let display_desc = skill.description.clone();
                let key = crate::skill_key(skill);
                if is_cursor {
                    let skill_section = usize::from(!cmd_actions.is_empty());
                    active_path = Some(
                        gpui_kit::base::IndexPath::new(skill_actions.len()).section(skill_section),
                    );
                }
                skill_actions.push(skill.name.clone());
                skill_group = skill_group.item(
                    MonoCommandItem::new(format!("chat-skill-item-{key}"), item_label).child(
                        move |_, cx| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex_row_dir(cx)
                                .items_center()
                                .gap(metrics::SPACE_6)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(metrics::FONT_SIZE_SM)
                                        .text_color(theme.fg)
                                        .child(display_name.clone()),
                                )
                                .when(!display_desc.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(metrics::FONT_SIZE_XS)
                                            .text_color(theme.fg_3)
                                            .child(display_desc.clone()),
                                    )
                                })
                        },
                    ),
                );
            }
        }
    }

    let has_cmd = !cmd_actions.is_empty();
    let has_skill = !skill_actions.is_empty();
    let cmd_count = cmd_actions.len();
    let skill_section = usize::from(has_cmd);
    let confirm_entity = cx.entity();
    let mut command = MonoCommand::new(&command_state)
        .searchable(false)
        .filterable(false)
        .bordered(false)
        .list_box(false)
        .controlled_selected(active_path)
        .on_confirm(move |ix, window, cx| {
            let chosen_cmd = if has_cmd && ix.section == 0 {
                cmd_actions.get(ix.row).copied()
            } else {
                None
            };
            let chosen_skill = if has_skill && ix.section == skill_section {
                skill_actions.get(ix.row).cloned()
            } else {
                None
            };
            confirm_entity.update(cx, |pane, cx| {
                if let Some(kind) = chosen_cmd {
                    pane.execute_slash_command(kind, cx);
                } else if let Some(skill_name) = chosen_skill {
                    pane.pick_skill(skill_name, cx);
                }
                pane.composer
                    .update(cx, |input, cx| input.focus(window, cx));
            });
        });
    if has_cmd {
        command = command.group(cmd_group);
    }
    if has_skill {
        command = command.group(skill_group);
    }

    #[cfg(any(test, feature = "test-support"))]
    {
        let skill_cursor = cursor.saturating_sub(cmd_count);
        active_option.set(super::test_support::record_slash_list(
            skills_only,
            skill_cursor,
        ));
    }
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = cmd_count;

    pop.child(command).into_any_element()
}

fn queued_list(pane: &ChatView, cx: &mut Context<ChatView>) -> AnyElement {
    if pane.conversation.queued.is_empty() {
        return div().into_any_element();
    }
    let theme = pane.theme(cx);
    let mut list = SurfaceCard::subtle(theme)
        .id("agent-queued-list")
        .role(Role::List)
        .rounded(metrics::RADIUS_LG)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_4)
        .p(metrics::SPACE_6)
        .aria_label(SharedString::from(pane.t(cx, "agent.composer.queueLabel")));
    for item in pane.conversation.queued.clone() {
        let id = item.id;
        let can_send = !pane.is_streaming() && !pane.busy_action;
        let queue_btn =
            |prefix: &str,
             icon: IconName,
             label_key: &str,
             disabled: bool,
             cx: &mut Context<ChatView>,
             on_click: fn(&mut ChatView, u64, &mut Context<ChatView>)| {
                MonoButton::icon_only(format!("{prefix}-{id}"), icon, pane.t(cx, label_key))
                    .variant(MonoButtonVariant::Subtle)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .disabled(disabled)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |pane, _, _, cx| on_click(pane, id, cx)))
            };
        list = list.child(
            SurfaceCard::stage(theme)
                .id(SharedString::from(format!("chat-queued-{id}")))
                .role(Role::ListItem)
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .px(metrics::SPACE_8)
                .h(metrics::CONTROL_H_MD)
                .rounded(metrics::RADIUS_SM)
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_size(metrics::FONT_SIZE_2XS)
                        .text_color(theme.fg_3)
                        .child(pane.t(cx, "agent.tool.status.queued")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(metrics::FONT_SIZE_SM)
                        .child(item.text.clone().test_text(item.text.clone())),
                )
                .child(queue_btn(
                    "chat-queue-edit",
                    IconName::Pencil,
                    "agent.menu.rename",
                    false,
                    cx,
                    ChatView::edit_queued,
                ))
                .child(queue_btn(
                    "chat-queue-send",
                    IconName::ArrowUp,
                    "agent.composer.send",
                    !can_send,
                    cx,
                    ChatView::send_queued_now,
                ))
                .child(queue_btn(
                    "chat-queue-cancel",
                    IconName::X,
                    "agent.composer.queueCancel",
                    false,
                    cx,
                    ChatView::cancel_queued,
                )),
        );
    }
    list.into_any_element()
}

pub(crate) fn is_submit(event: &InputEvent) -> bool {
    matches!(event, InputEvent::PressEnter { shift: false, .. })
}
