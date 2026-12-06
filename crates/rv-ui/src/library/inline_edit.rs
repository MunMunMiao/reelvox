//! Single-cell editing for writable library rows.

use rv_ui_kit::components::{MonoInput, MonoInputSize};
use std::collections::BTreeMap;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    App, AppContext, Context, Entity, EntityInputHandler, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, SharedString, Styled, Subscription,
    Window, div,
};
use rv_core::{
    ColumnId, EditSource, FieldAction, LibraryQuery, Locale, TrackEditPlan, TrackRow,
    UpdateTagsInput,
};

use super::TrackTableView;
use crate::state::TrackSelectMode;
use rv_ui_kit::components::ToastTone;

pub(super) struct InlineEdit {
    track_id: i64,
    column: ColumnId,
    /// The row as it was when editing started; used when a reload has dropped it from the
    /// page (the save itself is still validated by the backend).
    row: TrackRow,
    query: LibraryQuery,
    original: String,
    input: Entity<InputState>,
    saving: bool,
    error: Option<(String, String)>,
    _events: Subscription,
}

pub(super) struct EditPaint {
    pub track_id: i64,
    pub column: ColumnId,
    input: Entity<InputState>,
    saving: bool,
}

impl InlineEdit {
    pub(super) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    pub(super) fn paint(&self) -> EditPaint {
        EditPaint {
            track_id: self.track_id,
            column: self.column,
            input: self.input.clone(),
            saving: self.saving,
        }
    }
}

impl EditPaint {
    pub(super) fn render(
        &self,
        locale: Locale,
        theme: rv_ui_kit::theme::MonoTheme,
        table: Entity<TrackTableView>,
    ) -> impl IntoElement {
        let input = self.input.clone();
        div()
            .w_full()
            .on_mouse_down_out(move |event, window, cx| {
                if event.button == MouseButton::Left && !composing(&input, window, cx) {
                    table.update(cx, |this, cx| {
                        if this
                            .editor
                            .as_ref()
                            .is_some_and(|editor| editor.input == input)
                        {
                            this.commit_cell(window, true, false, cx);
                        }
                    });
                }
            })
            .child(
                MonoInput::new(&self.input, theme)
                    .size(MonoInputSize::Sm)
                    .id(SharedString::from(format!(
                        "track-inline-{}-{}",
                        self.column.as_str(),
                        self.track_id
                    )))
                    .w_full()
                    .disabled(self.saving)
                    .aria_label(SharedString::from(rv_i18n::column_label(
                        locale,
                        self.column,
                    ))),
            )
    }
}

impl TrackTableView {
    pub(super) fn edit_focused_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor {
            if !editor.saving {
                editor.input.update(cx, |input, cx| input.focus(window, cx));
            }
            return;
        }
        let selection = self.selection_slice.read(cx);
        let state = self.state.read(cx);
        if selection.selected_track_ids().len() > 1 {
            let message = state.t("library.inlineEdit.multipleSelection");
            self.state.update(cx, |state, cx| {
                state.push_toast(message, ToastTone::Info, cx)
            });
            return;
        }
        let Some(track_id) = self
            .focused_track_id
            .or_else(|| selection.active_track_id())
        else {
            return;
        };
        let Some(index) = state.track_index_by_id(track_id) else {
            return;
        };
        let Some(row) = state.tracks_page().rows.get(index) else {
            return;
        };
        let column = self
            .focused_column
            .filter(|column| self.column_order.contains(column))
            .filter(|column| tag_key(*column).is_some());
        let Some(column) = column else {
            return;
        };
        if let Some(reason) = edit_block_reason(row, column) {
            self.state.update(cx, |state, cx| {
                state.push_toast(state.t(reason), ToastTone::Warn, cx)
            });
            return;
        }
        let query = state.query().clone();
        let original = edit_value(row, column);
        let row = row.clone();
        self.select_row(track_id, TrackSelectMode::Replace, cx);
        self.scroll_handle
            .scroll_to_item(index, gpui_kit::ScrollStrategy::Nearest);
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(original.clone(), window, cx);
            input.select_all(window, cx);
            input
        });
        let events = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            if this
                .editor
                .as_ref()
                .is_none_or(|editor| editor.input != *input)
            {
                return;
            }
            match event {
                InputEvent::PressEnter { .. } if !composing(input, window, cx) => {
                    this.commit_cell(window, false, false, cx);
                }
                InputEvent::Blur if !composing(input, window, cx) => {
                    this.commit_cell(window, true, false, cx)
                }
                InputEvent::Change => {
                    let value = input.read(cx).value();
                    if let Some(editor) = this.editor.as_mut()
                        && editor
                            .error
                            .as_ref()
                            .is_some_and(|(rejected, _)| rejected != value.trim())
                    {
                        editor.error = None;
                        cx.notify();
                    }
                }
                _ => {}
            }
        });
        self.editor = Some(InlineEdit {
            track_id,
            column,
            row,
            query,
            original,
            input: input.clone(),
            saving: false,
            error: None,
            _events: events,
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(super) fn inline_edit_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &self.editor else {
            return;
        };
        if event.keystroke.key == "escape"
            && editor.has_focus(window, cx)
            && !composing(&editor.input, window, cx)
        {
            self.editor = None;
            self.row_focus.focus(window, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn finish_hidden_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let state = self.state.read(cx);
        if self.column_order.contains(&editor.column)
            && state.track_index_by_id(editor.track_id).is_some()
        {
            if &editor.query != state.query() {
                editor.query = state.query().clone();
            }
        } else if !editor.saving {
            self.commit_cell(window, true, true, cx);
        }
    }

    pub(super) fn finish_editor_for_locate(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(editor) = &self.editor {
            if !editor.saving && editor.error.is_none() {
                self.commit_cell(window, true, false, cx);
            }
            return self.editor.is_some();
        }
        false
    }

    pub(super) fn inline_error(&self) -> Option<&str> {
        self.editor
            .as_ref()?
            .error
            .as_ref()
            .map(|(_, message)| message.as_str())
    }

    fn commit_cell(
        &mut self,
        window: &mut Window,
        blurred: bool,
        hidden: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if editor.saving {
            return;
        }
        let value = editor.input.read(cx).value().trim().to_owned();
        if blurred
            && !hidden
            && editor
                .error
                .as_ref()
                .is_some_and(|(rejected, _)| rejected == &value)
        {
            return;
        }
        if value == editor.original.trim() {
            self.editor = None;
            if !blurred {
                self.row_focus.focus(window, cx);
            }
            cx.notify();
            return;
        }
        let state = self.state.read(cx);
        let row = state
            .track_by_id(editor.track_id)
            .cloned()
            .unwrap_or_else(|| editor.row.clone());
        let key = tag_key(editor.column).expect("editable column");
        let validation_key = if editor.column == ColumnId::Year {
            "YEAR"
        } else {
            key
        };
        let error = edit_block_reason(&row, editor.column)
            .map(|reason| state.t(reason))
            .or_else(|| {
                rv_core::validate_tag_value(
                    validation_key,
                    &value,
                    rv_core::TagValuePolicy::Structured,
                )
                .is_err()
                .then(|| invalid_value_label(state.locale(), key, editor.column))
            });
        if let Some(error) = error {
            if hidden {
                self.editor = None;
                self.state
                    .update(cx, |state, cx| state.push_toast(error, ToastTone::Err, cx));
            } else {
                editor.error = Some((value, error));
                if blurred {
                    let input = editor.input.clone();
                    cx.defer_in(window, move |this, window, cx| {
                        if this
                            .editor
                            .as_ref()
                            .is_some_and(|editor| editor.input == input && !editor.saving)
                        {
                            input.update(cx, |input, cx| input.focus(window, cx));
                        }
                    });
                }
            }
            cx.notify();
            return;
        }
        editor.saving = true;
        editor.error = None;
        let track_id = editor.track_id;
        let input_id = editor.input.entity_id();
        let submitted = value.clone();
        editor.query = state.query().clone();
        let fields = BTreeMap::from([(
            key.to_owned(),
            if value.is_empty() {
                FieldAction::Clear
            } else {
                FieldAction::Set {
                    values: vec![value],
                }
            },
        )]);
        let view = cx.entity().downgrade();
        if !blurred {
            self.row_focus.focus(window, cx);
        }
        self.state.update(cx, |state, cx| {
            let app = state.app().clone();
            state.spawn_app_task(
                cx,
                async move {
                    app.update_tags(UpdateTagsInput {
                        source: Some(EditSource::UiSingle),
                        // Locale-neutral: history names a UI edit by its title when shown.
                        summary: String::new(),
                        edits: vec![TrackEditPlan {
                            track_id,
                            fields,
                            cover: None,
                        }],
                    })
                    .await
                },
                move |state, result, cx| {
                    let error = match result {
                        Ok(receipt) => {
                            if !receipt.updated_track_ids.is_empty() {
                                state.set_last_edit_batch_id(Some(receipt.batch_id), cx);
                            }
                            state.reload_after_write(cx);
                            if receipt.unsaved_warnings.is_empty() {
                                state.push_toast(
                                    state.t("library.inlineEdit.toast.saved"),
                                    ToastTone::Ok,
                                    cx,
                                );
                                None
                            } else {
                                Some(state.t("library.inlineEdit.unsaved.readBackMismatch"))
                            }
                        }
                        Err(error) => Some(error.to_string()),
                    };
                    if let Some(message) = &error {
                        state.push_toast(message.clone(), ToastTone::Err, cx);
                    }
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |this, cx| {
                            if let Some(editor) = &mut this.editor
                                && editor.input.entity_id() == input_id
                            {
                                if error.is_some() && !hidden {
                                    editor.saving = false;
                                    editor.error = error.map(|message| (submitted, message));
                                } else {
                                    this.editor = None;
                                }
                                cx.notify();
                            }
                        });
                    });
                },
            );
        });
        cx.notify();
    }
}

fn composing(input: &Entity<InputState>, window: &mut Window, cx: &mut App) -> bool {
    input.update(cx, |input, cx| {
        input.marked_text_range(window, cx).is_some()
    })
}

fn tag_key(column: ColumnId) -> Option<&'static str> {
    Some(match column {
        ColumnId::Title => "TITLE",
        ColumnId::Artist => "ARTIST",
        ColumnId::Album => "ALBUM",
        ColumnId::AlbumArtist => "ALBUMARTIST",
        ColumnId::Genre => "GENRE",
        ColumnId::Year => "DATE",
        ColumnId::TrackNo => "TRACKNUMBER",
        ColumnId::DiscNo => "DISCNUMBER",
        _ => return None,
    })
}

fn edit_value(row: &TrackRow, column: ColumnId) -> String {
    match column {
        ColumnId::Title => row.title.clone(),
        ColumnId::Artist => row.artist.clone(),
        ColumnId::Album => row.album.clone(),
        ColumnId::AlbumArtist => row.album_artist.clone(),
        ColumnId::Genre => row.genre.clone(),
        ColumnId::Year => row.year.map(|year| year.to_string()),
        ColumnId::TrackNo => row.track_no.map(|no| no.to_string()),
        ColumnId::DiscNo => row.disc_no.map(|no| no.to_string()),
        _ => None,
    }
    .unwrap_or_default()
}

fn edit_block_reason(row: &TrackRow, column: ColumnId) -> Option<&'static str> {
    if row.missing {
        Some("library.inlineEdit.missingNotice")
    } else if row.scan_error {
        Some("library.inlineEdit.unreadableNotice")
    } else if !row.writable {
        Some("library.inlineEdit.readOnlyNotice")
    } else if row.cue_path.is_some() && matches!(column, ColumnId::TrackNo | ColumnId::DiscNo) {
        Some("library.inlineEdit.cue.fieldReadOnly")
    } else {
        None
    }
}

pub(super) fn can_edit(row: &TrackRow, column: ColumnId) -> bool {
    tag_key(column).is_some() && edit_block_reason(row, column).is_none()
}

fn invalid_value_label(locale: Locale, key: &str, column: ColumnId) -> String {
    let field = rv_i18n::column_label(locale, column);
    let message = rv_i18n::t(locale, "library.inlineEdit.unsaved.valueRejected");
    match key {
        "DATE" => format!("{field} · YYYY (1000–9999) · {message}"),
        "TRACKNUMBER" | "DISCNUMBER" => format!("{field} · {message}"),
        _ => message.to_owned(),
    }
}
