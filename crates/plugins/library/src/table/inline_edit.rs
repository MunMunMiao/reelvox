use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, ElementId, Entity, EntityInputHandler, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Styled, Subscription, Window, div, px,
};
use rv_core::{ColumnId, Locale, TagValuePolicy, TrackRow, validate_tag_value};
use rv_i18n::{column_label, t};
use rv_ui_kit::components::{MonoInput, MonoInputSize, ToastTone};
use rv_ui_kit::theme::MonoTheme;

use super::TrackTableView;
use crate::state::InlineTagField;

const INLINE_INPUT_HEIGHT_PX: f32 = 22.;

#[derive(Debug, Clone)]
pub(super) struct InlineEditPaint {
    pub(super) track_id: i64,
    pub(super) col: ColumnId,
    pub(super) input: Entity<InputState>,
    pub(super) saving: bool,
}

#[derive(Debug)]
pub(super) struct InlineEditSession {
    pub(super) track_id: i64,
    pub(super) col: ColumnId,
    pub(super) field: InlineTagField,
    pub(super) original: String,
    pub(super) input: Entity<InputState>,
    pub(super) saving: bool,
    pub(super) _sub: Subscription,
}

impl InlineEditSession {
    pub(super) fn paint(&self) -> InlineEditPaint {
        InlineEditPaint {
            track_id: self.track_id,
            col: self.col,
            input: self.input.clone(),
            saving: self.saving,
        }
    }
}

pub(super) fn inline_field_for_column(col: ColumnId) -> Option<InlineTagField> {
    match col {
        ColumnId::Title => Some(InlineTagField::Title),
        ColumnId::Artist => Some(InlineTagField::Artist),
        ColumnId::Album => Some(InlineTagField::Album),
        ColumnId::AlbumArtist => Some(InlineTagField::AlbumArtist),
        ColumnId::Genre => Some(InlineTagField::Genre),
        ColumnId::Year => Some(InlineTagField::Year),
        ColumnId::TrackNo => Some(InlineTagField::TrackNo),
        ColumnId::DiscNo => Some(InlineTagField::DiscNo),
        _ => None,
    }
}

pub(super) fn edit_block_reason(row: &TrackRow, column: ColumnId) -> Option<&'static str> {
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

fn invalid_value_label(locale: Locale, key: &str, column: ColumnId) -> String {
    let field = column_label(locale, column);
    let message = t(locale, "library.inlineEdit.unsaved.valueRejected");
    match key {
        "YEAR" | "DATE" => format!("{field} · YYYY (1000–9999) · {message}"),
        "TRACKNUMBER" | "DISCNUMBER" => format!("{field} · {message}"),
        _ => message.to_owned(),
    }
}

fn composing(input: &Entity<InputState>, window: &mut Window, cx: &mut App) -> bool {
    input.update(cx, |input, cx| {
        input.marked_text_range(window, cx).is_some()
    })
}

impl TrackTableView {
    pub(super) fn start_inline_edit(
        &mut self,
        track_id: i64,
        col: ColumnId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = inline_field_for_column(col) else {
            return;
        };
        let locale = self.host.services().locale(cx);
        let row = {
            let s = self.state.read(cx);
            if s.selected_track_ids().len() > 1 {
                self.host.services().push_toast(
                    t(locale, "library.inlineEdit.multipleSelection").to_owned(),
                    ToastTone::Info,
                    cx,
                );
                return;
            }
            let Some(row) = s.track_by_id(track_id).cloned() else {
                return;
            };
            row
        };

        if let Some(reason) = edit_block_reason(&row, col) {
            self.host
                .services()
                .push_toast(t(locale, reason).to_owned(), ToastTone::Warn, cx);
            return;
        }

        let initial = match field {
            InlineTagField::Title => row.title.clone().unwrap_or_default(),
            InlineTagField::Artist => row.artist.clone().unwrap_or_default(),
            InlineTagField::Album => row.album.clone().unwrap_or_default(),
            InlineTagField::AlbumArtist => row.album_artist.clone().unwrap_or_default(),
            InlineTagField::Genre => row.genre.clone().unwrap_or_default(),
            InlineTagField::Year => row.year.map(|y| y.to_string()).unwrap_or_default(),
            InlineTagField::TrackNo => row.track_no.map(|n| n.to_string()).unwrap_or_default(),
            InlineTagField::DiscNo => row.disc_no.map(|n| n.to_string()).unwrap_or_default(),
        };

        if self.inline_edit.is_some() {
            self.cancel_inline_edit(cx);
        }

        self.inline_error = None;
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(initial.clone(), window, cx);
            input.select_all(window, cx);
            input
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        let sub = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            if this
                .inline_edit
                .as_ref()
                .is_none_or(|session| session.input != *input)
            {
                return;
            }
            match event {
                InputEvent::PressEnter { .. } if !composing(input, window, cx) => {
                    this.commit_inline_edit(false, cx);
                }
                InputEvent::Blur if !composing(input, window, cx) => {
                    this.commit_inline_edit(true, cx);
                }
                InputEvent::Change if this.inline_error.take().is_some() => {
                    cx.notify();
                }
                _ => {}
            }
        });
        self.host.services().note_text_editing(true, cx);
        self.inline_edit = Some(InlineEditSession {
            track_id,
            col,
            field,
            original: initial,
            input,
            saving: false,
            _sub: sub,
        });
        cx.notify();
    }

    pub(super) fn commit_inline_edit(&mut self, blurred: bool, cx: &mut Context<Self>) {
        let Some(session) = &mut self.inline_edit else {
            return;
        };
        if session.saving {
            return;
        }
        let value = session.input.read(cx).value().trim().to_owned();
        if value == session.original.trim() {
            self.inline_edit = None;
            self.inline_error = None;
            self.host.services().note_text_editing(false, cx);
            cx.notify();
            return;
        }

        let validation_key = session.field.validation_key();
        let policy = match session.field {
            InlineTagField::Year | InlineTagField::TrackNo | InlineTagField::DiscNo => {
                TagValuePolicy::Structured
            }
            _ => TagValuePolicy::Raw,
        };
        if validate_tag_value(validation_key, &value, policy).is_err() {
            let locale = self.host.services().locale(cx);
            let message = invalid_value_label(locale, validation_key, session.col);
            self.inline_error = Some(message.clone());
            self.host.services().push_toast(message, ToastTone::Err, cx);
            if blurred {
                self.inline_edit = None;
                self.host.services().note_text_editing(false, cx);
            }
            cx.notify();
            return;
        }

        let track_id = session.track_id;
        let field = session.field;
        session.saving = true;
        let view = cx.entity().clone();
        self.state.update(cx, |state, cx| {
            state.update_inline_tag_with_callback(
                track_id,
                field,
                value,
                cx,
                move |_, result, cx| {
                    view.update(cx, |this, cx| {
                        this.host.services().note_text_editing(false, cx);
                        match result {
                            Ok(()) => {
                                this.inline_edit = None;
                                this.inline_error = None;
                            }
                            Err(msg) => {
                                this.inline_error = Some(msg);
                                this.inline_edit = None;
                            }
                        }
                        cx.notify();
                    });
                },
            );
        });
        cx.notify();
    }

    pub(super) fn cancel_inline_edit(&mut self, cx: &mut Context<Self>) {
        let cleared_edit = self.inline_edit.take().is_some();
        let cleared_err = self.inline_error.take().is_some();
        if cleared_edit {
            self.host.services().note_text_editing(false, cx);
        }
        if cleared_edit || cleared_err {
            cx.notify();
        }
    }
}

pub(super) fn render_inline_editor(
    paint: Option<&InlineEditPaint>,
    view: Entity<TrackTableView>,
    track_id: i64,
    col: ColumnId,
    theme: &MonoTheme,
) -> Option<AnyElement> {
    let paint = paint?;
    if paint.track_id != track_id || paint.col != col {
        return None;
    }
    let input = paint.input.clone();
    let view_mouse_out = view.clone();
    Some(
        div()
            .id(ElementId::Name(
                format!("inline-edit-{track_id}-{}", col.as_str()).into(),
            ))
            .w_full()
            .h(px(INLINE_INPUT_HEIGHT_PX))
            .flex()
            .items_center()
            .on_mouse_down_out(move |ev, window, cx| {
                if ev.button == MouseButton::Left && !composing(&input, window, cx) {
                    view_mouse_out.update(cx, |this, cx| {
                        this.commit_inline_edit(true, cx);
                    });
                }
            })
            .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    view.update(cx, TrackTableView::cancel_inline_edit);
                    cx.stop_propagation();
                }
            })
            .child(
                MonoInput::new(&paint.input, *theme)
                    .id(gpui_kit::SharedString::from(format!(
                        "track-inline-{}-{}",
                        col.as_str(),
                        track_id
                    )))
                    .size(MonoInputSize::Sm)
                    .disabled(paint.saving)
                    .cleanable(false),
            )
            .into_any_element(),
    )
}
