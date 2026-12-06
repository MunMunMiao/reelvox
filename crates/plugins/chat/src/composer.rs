//! Composer, queued follow-ups, slash skills, and the quick-attach menu.

use rv_ui_kit::components::MonoTextarea;
use rv_ui_kit::theme::metrics;
use std::{cell::Cell, rc::Rc};

use gpui_kit::assets::IconName;
use gpui_kit::base::{FocusTrapElement as _, LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::component::input::{
    Enter, IndentInline, InputEvent, MoveDown, MoveUp, OutdentInline,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    A11ySubtreeBuilder, AnyElement, App, AvailableSpace, Bounds, Element, ElementId,
    EntityInputHandler, Focusable, GlobalElementId, InspectorElementId, IntoElement, LayoutId,
    Pixels, Role, SharedString, TextAlign, Window, accesskit, canvas, div, px, size,
};

use super::ChatView;
use super::model_effort::render_model_effort;
use rv_ui_kit::components::{
    AnchoredPopover, BadgeVariant, MonoButton, MonoButtonSize, MonoButtonVariant, MonoMenuRow,
    MonoTagChip, StatusBadge, disclosure_chevron, mono_menu_separator, move_menu_focus,
};

/// Tallest the "+" attachment menu may grow before it scrolls.
const PLUS_MENU_MAX_HEIGHT: gpui_kit::Pixels = px(210.);
/// Tallest the slash-command skill picker may grow before its inner list scrolls
/// (fits all 7 bundled skills plus the pinned description bar and settings footer).
const SKILL_PICKER_MAX_HEIGHT: gpui_kit::Pixels = px(300.);

pub(crate) fn render_composer(
    pane: &ChatView,
    window: &mut gpui_kit::Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let streaming = pane.is_streaming();
    let focused = pane.composer.read(cx).focus_handle(cx).is_focused(window);
    let slash_open = pane.skill_popup_open();
    let picker_anchor = Rc::new(Cell::new(None));
    div()
        .id("chat-composer")
        .test_support()
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .gap_2()
        .key_context("Input")
        .capture_action(cx.listener(|pane, _: &Enter, window, cx| {
            if pane.composer.read(cx).focus_handle(cx).is_focused(window)
                && (composer_is_composing(pane, window, cx)
                    || pane
                        .composer_ime
                        .intercept_enter(cx.background_executor().now()))
            {
                cx.stop_propagation();
            }
        }))
        .capture_action(cx.listener(|pane, _: &MoveUp, window, cx| {
            handle_skill_key(pane, "up", window, cx);
        }))
        .capture_action(cx.listener(|pane, _: &MoveDown, window, cx| {
            handle_skill_key(pane, "down", window, cx);
        }))
        .capture_action(cx.listener(|pane, _: &IndentInline, window, cx| {
            if pane.composer.read(cx).focus_handle(cx).is_focused(window) {
                if composer_is_composing(pane, window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if pane.skill_popup_open()
                    && !pane.busy_action
                    && let Some(skill) = pane.filtered_skills().get(pane.skill_cursor).cloned()
                {
                    pane.pick_skill(skill.name, cx);
                } else {
                    window.focus_next(cx);
                }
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
        .child(attachment_row(pane, cx))
        .child(
            div()
                .id("chat-composer-slash-editor")
                .test_support()
                .relative()
                .w_full()
                .when(slash_open, |this| {
                    let anchor = picker_anchor.clone();
                    this.child(
                        canvas(
                            move |bounds, _, _| anchor.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                })
                .child(
                    div()
                        .id("chat-composer-pill")
                        .test_support()
                        .w_full()
                        .rounded(metrics::RADIUS_XL)
                        .border_1()
                        .border_color(if focused && window.last_input_was_keyboard() {
                            theme.focus
                        } else if focused {
                            theme.fg_3
                        } else {
                            theme.input_border
                        })
                        .shadow(rv_ui_kit::theme::mono_composer_shadow(&theme))
                        .bg(theme.bg_elev)
                        .pt(metrics::SPACE_12)
                        .pb(metrics::SPACE_10)
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_2)
                        .child(
                            div()
                                .id("chat-composer-input")
                                .test_support()
                                .w_full()
                                .min_w_0()
                                .px(metrics::SPACE_14)
                                .pb(metrics::SPACE_6)
                                .on_mouse_down(
                                    gpui_kit::MouseButton::Left,
                                    cx.listener(|pane, _, window, cx| {
                                        pane.composer
                                            .update(cx, |input, cx| input.focus(window, cx));
                                    }),
                                )
                                .child(composer_editor(pane, window, cx, picker_anchor)),
                        )
                        .child(
                            div()
                                .id("chat-composer-model-row")
                                .test_support()
                                .w_full()
                                .px(metrics::SPACE_10)
                                .h(metrics::CONTROL_H_MD)
                                .flex_row_dir(cx)
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(plus_menu(pane, window, cx))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_row_dir(cx)
                                        .items_center()
                                        .gap(metrics::SPACE_6)
                                        .child(render_model_effort(pane, window, cx))
                                        .child(send_or_stop(pane, streaming, cx)),
                                ),
                        ),
                ),
        )
        .into_any_element()
}

fn composer_editor(
    pane: &ChatView,
    window: &mut Window,
    cx: &mut Context<ChatView>,
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
) -> AnyElement {
    let placeholder = pane.t(cx, "agent.composer.placeholderGlobal");
    let editor = MonoTextarea::unframed(&pane.composer).disabled(pane.busy_action);
    if !pane.skill_popup_open() {
        return editor
            .accessibility_id("chat-composer-editor")
            .aria_label(pane.t(cx, "agent.composer.label"))
            .into_any_element();
    }

    let skills = pane.filtered_skills();
    let cursor = pane.skill_cursor.min(skills.len().saturating_sub(1));
    let active_option = Rc::new(Cell::new(None));
    let picker = skill_popover(pane, &skills, window, cx, active_option.clone(), anchor);
    let label = pane.t(cx, "agent.composer.label");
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
            description: skills.get(cursor).map(|skill| skill.name.clone()),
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

// Prepaint the picker under the native editor so GPUI can report its active descendant.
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
            self.a11y_role().expect("composer role"),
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

fn composer_is_composing(
    pane: &ChatView,
    window: &mut gpui_kit::Window,
    cx: &mut Context<ChatView>,
) -> bool {
    pane.composer.update(cx, |input, cx| {
        input.marked_text_range(window, cx).is_some()
    })
}

fn handle_skill_key(
    pane: &mut ChatView,
    key: &str,
    window: &mut gpui_kit::Window,
    cx: &mut Context<ChatView>,
) {
    if !pane.composer.read(cx).focus_handle(cx).is_focused(window) {
        return;
    }
    if composer_is_composing(pane, window, cx) {
        return;
    }
    if !pane.skill_popup_open() || pane.busy_action {
        return;
    }
    let skills = pane.filtered_skills();
    match key {
        "up" if !skills.is_empty() => pane.move_skill_cursor(-1, cx),
        "down" if !skills.is_empty() => pane.move_skill_cursor(1, cx),
        _ => return,
    }
    cx.stop_propagation();
}

fn queued_list(pane: &ChatView, cx: &mut Context<ChatView>) -> AnyElement {
    if pane.conversation.queued.is_empty() {
        return div().into_any_element();
    }
    let theme = pane.theme(cx);
    let mut list = div()
        .id("agent-queued-list")
        .test_support()
        .role(Role::List)
        .flex()
        .flex_col()
        .gap_1()
        .rounded(px(theme.radius_lg))
        .border_1()
        .border_color(theme.border)
        .bg(theme.bg)
        .p(metrics::SPACE_6)
        .aria_label(SharedString::from(pane.t(cx, "agent.composer.queueLabel")));
    for item in pane.conversation.queued.clone() {
        let edit_id = item.id;
        let send_id = item.id;
        let cancel_id = item.id;
        let can_send = !pane.is_streaming() && !pane.busy_action;
        list = list.child(
            div()
                .id(SharedString::from(format!("chat-queued-{}", item.id)))
                .test_support()
                .role(Role::ListItem)
                .flex_row_dir(cx)
                .items_center()
                .gap_2()
                .px_2()
                .h(metrics::CONTROL_H_MD)
                .rounded(px(theme.radius_sm))
                .bg(theme.bg_subtle)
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
                .child(
                    MonoButton::icon_only(
                        format!("chat-queue-edit-{}", item.id),
                        IconName::Pencil,
                        pane.t(cx, "agent.menu.rename"),
                    )
                    .variant(MonoButtonVariant::Subtle)
                    .size(MonoButtonSize::Xs)
                    .build_base(&theme)
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation()
                    })
                    .on_click(cx.listener(move |pane, _, _, cx| pane.edit_queued(edit_id, cx))),
                )
                .child(
                    MonoButton::icon_only(
                        format!("chat-queue-send-{}", item.id),
                        IconName::ArrowUp,
                        pane.t(cx, "agent.composer.send"),
                    )
                    .variant(MonoButtonVariant::Subtle)
                    .size(MonoButtonSize::Xs)
                    .build_base(&theme)
                    .disabled(!can_send)
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation()
                    })
                    .on_click(cx.listener(move |pane, _, _, cx| pane.send_queued_now(send_id, cx))),
                )
                .child(
                    MonoButton::icon_only(
                        format!("chat-queue-cancel-{}", item.id),
                        IconName::X,
                        pane.t(cx, "agent.composer.queueCancel"),
                    )
                    .variant(MonoButtonVariant::Subtle)
                    .size(MonoButtonSize::Xs)
                    .build_base(&theme)
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation()
                    })
                    .on_click(cx.listener(move |pane, _, _, cx| pane.cancel_queued(cancel_id, cx))),
                ),
        );
    }
    list.into_any_element()
}

fn attachment_row(pane: &ChatView, cx: &mut Context<ChatView>) -> AnyElement {
    let theme = pane.theme(cx);
    let mut row = div().flex_row_dir(cx).flex_wrap().gap_1();
    let mut any = false;
    for skill in pane.chat.attached_skills.clone() {
        any = true;
        let remove_name = skill.clone();
        let label = pane.t_args(cx, "agent.composer.skill", &[("name", skill.as_str())]);
        let remove_aria = pane.t_args(
            cx,
            "agent.composer.skillRemove",
            &[("name", remove_name.as_str())],
        );
        row = row.child(
            MonoTagChip::new(format!("chat-skill-pill-{skill}"), label, theme)
                .rounded_full(true)
                .on_close(
                    format!("chat-skill-remove-{skill}"),
                    remove_aria,
                    cx.listener(move |pane, _, _, cx| pane.remove_skill(&remove_name, cx)),
                ),
        );
    }
    if pane.attach_selected_tracks {
        let count = pane.selected_track_count(cx);
        if count > 0 {
            any = true;
            let label = if count == 1 {
                pane.t(cx, "agent.composer.selectionCountOne")
            } else {
                pane.t_args(
                    cx,
                    "agent.composer.selectionCount",
                    &[("count", &count.to_string())],
                )
            };
            row = row.child(
                MonoTagChip::new("chat-tracks-chip", label, theme)
                    .rounded_full(true)
                    .on_close(
                        "chat-tracks-chip-remove",
                        pane.t(cx, "agent.menu.deleteCancel"),
                        cx.listener(|pane, _, _, cx| pane.clear_track_attachment(cx)),
                    ),
            );
        }
    }
    if any {
        row.into_any_element()
    } else {
        div().into_any_element()
    }
}

fn plus_menu(
    pane: &ChatView,
    window: &mut gpui_kit::Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let popover_focus = window
        .use_keyed_state("chat-plus-popover-focus", cx, |_, cx| {
            cx.focus_handle().tab_stop(false)
        })
        .read(cx)
        .clone();
    let trigger = MonoButton::icon_only(
        "chat-plus-trigger",
        IconName::Plus,
        pane.t(cx, "agent.composer.plusAria"),
    )
    .variant(MonoButtonVariant::Subtle)
    .build_base(&theme)
    .track_focus(&pane.plus_focus)
    .disabled(pane.busy_action)
    .aria_expanded(pane.plus_open)
    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
        cx.stop_propagation()
    })
    .on_click(cx.listener(|pane, _, window, cx| pane.toggle_plus(window, cx)));

    let width = if pane.plus_open {
        pane.clamped_popover_width(230.0, 24.0, window, cx)
    } else {
        230.0
    };
    let view = cx.entity();
    let mut popover = AnchoredPopover::new("chat-plus-menu", theme)
        .p(metrics::SPACE_6)
        .open(pane.plus_open)
        .trigger(trigger)
        .prefer_above(true)
        .max_height(PLUS_MENU_MAX_HEIGHT)
        .w(px(width))
        .role(Role::Menu)
        .accessibility_label(pane.t(cx, "agent.composer.plusAria"))
        .scroll_handle(pane.plus_scroll.clone())
        .focus_handle(popover_focus)
        .initial_focus(pane.plus_menu_focus.clone())
        .trap_tab(false)
        .on_close(move |_, cx| {
            view.update(cx, |pane, cx| pane.close_popovers_without_focus(cx));
        });

    if pane.plus_open {
        popover = popover.child(plus_menu_body(pane, &theme, cx));
    }

    popover.into_any_element()
}

fn plus_menu_body(
    pane: &ChatView,
    theme: &rv_ui_kit::theme::MonoTheme,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let count = pane.selected_track_count(cx);
    let mcp = pane.connected_mcp_count();
    let manage = format!("{}…", pane.t(cx, "skills.section"));
    let skill_count = pane.enabled_skills_count();
    let badge = StatusBadge::new(
        "chat-plus-skill-count",
        skill_count.to_string(),
        BadgeVariant::Neutral,
        *theme,
    );
    let dot = div()
        .size(metrics::ICON_SIZE_3XS)
        .rounded_full()
        .bg(if mcp > 0 { theme.ok } else { theme.fg_3 });
    let mut menu = div()
        .id("chat-plus-menu-body")
        .test_support()
        .tab_group()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_2)
        .capture_key_down(cx.listener(|pane, event, window, cx| {
            move_menu_focus(&pane.plus_menu_focus, event, window, cx);
        }))
        .child(
            MonoMenuRow::new(
                "chat-plus-tracks",
                format!("{} ({count})", pane.t(cx, "library.transcode.addSelected")),
                *theme,
            )
            .h(metrics::CONTROL_H_MD)
            .icon(IconName::Plus)
            .role(Role::MenuItemCheckBox)
            .checked(pane.attach_selected_tracks)
            .disabled(count == 0)
            .scroll_into_view(&pane.plus_scroll)
            .on_click(cx.listener(|pane, _, window, cx| pane.toggle_attach_tracks(window, cx))),
        )
        .child(mono_menu_separator(theme))
        .child(
            MonoMenuRow::new(
                "chat-plus-skill",
                pane.t(cx, "agent.composer.attachSkill"),
                *theme,
            )
            .h(metrics::CONTROL_H_MD)
            .icon(IconName::Sparkles)
            .disabled(skill_count == 0)
            .trailing(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_2()
                    .child(badge)
                    .child(
                        Icon::new(disclosure_chevron(false, cx))
                            .size(metrics::ICON_SIZE_SM)
                            .text_color(theme.fg_3),
                    ),
            )
            .scroll_into_view(&pane.plus_scroll)
            .on_click(cx.listener(|pane, _, window, cx| pane.open_skill_picker(window, cx))),
        )
        .child(
            MonoMenuRow::new("chat-plus-manage-skills", manage, *theme)
                .h(metrics::CONTROL_H_MD)
                .icon(IconName::SlidersHorizontal)
                .scroll_into_view(&pane.plus_scroll)
                .on_click(cx.listener(|pane, _, window, cx| {
                    pane.dismiss_popovers(window, cx);
                    pane.open_settings_tab("skills", cx);
                })),
        )
        .child(
            MonoMenuRow::new(
                "chat-plus-mcp",
                pane.t_args(
                    cx,
                    "agent.composer.mcpStatus",
                    &[("count", &mcp.to_string())],
                ),
                *theme,
            )
            .h(metrics::CONTROL_H_MD)
            .icon(IconName::Plug)
            .trailing(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_2()
                    .child(dot)
                    .child(
                        Icon::new(disclosure_chevron(false, cx))
                            .size(metrics::ICON_SIZE_SM)
                            .text_color(theme.fg_3),
                    ),
            )
            .scroll_into_view(&pane.plus_scroll)
            .on_click(cx.listener(|pane, _, window, cx| {
                pane.dismiss_popovers(window, cx);
                pane.open_settings_tab("mcp", cx);
            })),
        );
    if pane.chat.conversation_id.is_some() {
        menu = menu.child(mono_menu_separator(theme)).child(
            MonoMenuRow::new(
                "chat-plus-compact",
                pane.t(cx, "agent.compaction.action"),
                *theme,
            )
            .icon(IconName::Minimize2)
            .disabled(pane.is_streaming() || pane.busy_action)
            .scroll_into_view(&pane.plus_scroll)
            .on_click(cx.listener(|pane, _, window, cx| {
                pane.dismiss_popovers(window, cx);
                pane.compact_active(cx);
            })),
        );
    }
    menu.focus_trap("chat-plus-menu-trap", &pane.plus_menu_focus)
        .into_any_element()
}

fn skill_popover(
    pane: &ChatView,
    skills: &[rv_core::SkillSummary],
    window: &gpui_kit::Window,
    cx: &mut Context<ChatView>,
    active_option: Rc<Cell<Option<accesskit::NodeId>>>,
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let width = pane.clamped_popover_width(280.0, 16.0, window, cx);
    let cursor = pane.skill_cursor.min(skills.len().saturating_sub(1));
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = &active_option;
    let pop = AnchoredPopover::new("chat-skill-popover", theme)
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
        .max_height(SKILL_PICKER_MAX_HEIGHT)
        .scrollable(false)
        .w(px(width))
        .role(Role::ListBox)
        .accessibility_label(pane.t(cx, "agent.composer.slashLabel"))
        .resolve_anchor(move |fallback| anchor.get().unwrap_or(fallback));
    let mut list = div()
        .id("chat-skill-list")
        .w_full()
        .min_w_0()
        .min_h(px(0.))
        .flex_shrink_1()
        .overflow_y_scroll()
        .track_scroll(&pane.skill_scroll)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_2);
    if pane.skills.is_empty() && !pane.catalog_loaded {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_size(metrics::FONT_SIZE_SM)
                .child(pane.t(cx, "agent.composer.slashLoading")),
        );
    } else if skills.is_empty() {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_3)
                .child(pane.t(cx, "agent.composer.slashEmpty")),
        );
    } else {
        for (index, skill) in skills.iter().enumerate() {
            let name = skill.name.clone();
            let description = skill.description.clone();
            let label = if description.is_empty() {
                name.clone()
            } else {
                format!("{name} — {description}")
            };
            list = list.child(
                MonoMenuRow::new(
                    format!("chat-skill-item-{}", super::skill_key(skill)),
                    name.clone(),
                    theme,
                )
                .aria_label(label)
                .h(metrics::CONTROL_H_MD)
                .icon(IconName::Sparkles)
                .trailing(
                    div()
                        .min_w_0()
                        .max_w(px(width * 0.48))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_3)
                        .child(description),
                )
                .role(Role::ListBoxOption)
                .selected(index == cursor)
                .aria_active_descendant(index == cursor)
                .tab_stop(false)
                .on_click(cx.listener(move |pane, _, window, cx| {
                    pane.pick_skill(name.clone(), cx);
                    pane.composer
                        .update(cx, |input, cx| input.focus(window, cx));
                })),
            );
        }
    }
    let mut footer = div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_2);
    if let Some(skill) = skills
        .get(cursor)
        .filter(|skill| !skill.description.trim().is_empty())
    {
        footer = footer.child(
            div()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .border_t(px(1.))
                .border_color(theme.border)
                .px(metrics::SPACE_8)
                .py(metrics::SPACE_6)
                .text_size(metrics::FONT_SIZE_XS)
                .line_height(metrics::LINE_HEIGHT_XS)
                .text_color(theme.fg_3)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(skill.description.clone()),
        );
    }
    footer = footer.child(mono_menu_separator(&theme)).child(
        MonoMenuRow::new(
            "chat-open-skills-settings",
            format!("{}…", pane.t(cx, "skills.section")),
            theme,
        )
        .icon(IconName::SlidersHorizontal)
        .tab_stop(false)
        .on_click(cx.listener(|pane, _, _, cx| pane.open_settings_tab("skills", cx))),
    );
    let pop = pop.child(list).child(footer);
    // Headless snapshots omit synthetic properties; exercise the same annotation with fixture IDs.
    #[cfg(any(test, feature = "test-support"))]
    active_option.set(super::test_support::record_slash_list(skills, cursor));
    pop.into_any_element()
}

fn send_or_stop(pane: &ChatView, streaming: bool, cx: &mut Context<ChatView>) -> AnyElement {
    if streaming {
        let mut actions = div().flex_row_dir(cx).items_center().gap_1();
        if !pane.chat.draft.trim().is_empty() {
            actions = actions.child(round_send(pane, pane.can_send(), cx));
        }
        actions.child(round_stop(pane, cx)).into_any_element()
    } else {
        round_send(pane, pane.can_send(), cx)
    }
}

fn round_send(pane: &ChatView, enabled: bool, cx: &mut Context<ChatView>) -> AnyElement {
    let theme = pane.theme(cx);
    MonoButton::icon_only(
        "chat-send-btn",
        IconName::ArrowUp,
        pane.t(cx, "agent.composer.send"),
    )
    .variant(MonoButtonVariant::Accent)
    .icon_size(metrics::ICON_SIZE_MD)
    .build_base(&theme)
    .disabled(!enabled)
    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
        cx.stop_propagation()
    })
    .on_click(cx.listener(|pane, _, _, cx| pane.submit_composer(cx)))
    .into_any_element()
}

fn round_stop(pane: &ChatView, cx: &mut Context<ChatView>) -> AnyElement {
    let theme = pane.theme(cx);
    let label = pane.t(cx, "agent.composer.stop");
    MonoButton::icon_only("chat-stop-btn", IconName::Square, label)
        .variant(MonoButtonVariant::Primary)
        .icon_size(metrics::ICON_SIZE_SM)
        .build_base(&theme)
        .disabled(!pane.can_stop())
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .on_click(cx.listener(|pane, _, _, cx| pane.stop_run(cx)))
        .into_any_element()
}

/// Re-export so focus/blur handlers stay next to the composer events.
pub(crate) fn is_submit(event: &InputEvent) -> bool {
    matches!(event, InputEvent::PressEnter { shift: false, .. })
}
