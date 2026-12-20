//! Form field layout & validation messaging ([`FormField`], [`FormFieldLayout`],
//! [`FieldMessage`], [`FieldSet`], [`FieldGroup`]).

use std::time::Duration;

use gpui_kit::base::{
    LogicalStyledExt as _, StyledExt as _, TestSupportExt as _, TestTextExt as _, Transition,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, FontWeight, IntoElement, ParentElement, Pixels, RenderOnce, Role,
    SharedString, StyleRefinement, Styled, Window, div, px,
};

use super::super::panel::FieldLabel;
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics};

const DEFAULT_LABEL_WIDTH_PX: Pixels = px(140.0);

/// Layout direction of a [`FormField`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormFieldLayout {
    #[default]
    Vertical,
    Horizontal,
}

/// Validation / helper feedback message rendered below a [`FormField`]'s control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldMessage {
    Error(SharedString),
    Warn(SharedString),
    Ok(SharedString),
}

impl FieldMessage {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Error(s) | Self::Warn(s) | Self::Ok(s) => s.as_str(),
        }
    }

    pub fn shared(&self) -> SharedString {
        match self {
            Self::Error(s) | Self::Warn(s) | Self::Ok(s) => s.clone(),
        }
    }
}

/// Standardized form field (label + optional required `*` + optional description + control +
/// animated validation [`FieldMessage`] with `aria_description`).
#[derive(IntoElement)]
pub struct FormField {
    id: Option<ElementId>,
    label: SharedString,
    required: bool,
    layout: FormFieldLayout,
    label_width: Pixels,
    description: Option<SharedString>,
    message: Option<FieldMessage>,
    control: Option<AnyElement>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(FormField, id, label, required, layout);

impl FormField {
    pub fn new(label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: None,
            label: label.into(),
            required: false,
            layout: FormFieldLayout::Vertical,
            label_width: DEFAULT_LABEL_WIDTH_PX,
            description: None,
            message: None,
            control: None,
            theme,
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        required: bool;
        layout: FormFieldLayout;
        label_width: Pixels;
        opt_into description: SharedString;
        opt message: FieldMessage;
        opt_el control;
    }

    /// Shorthand setting [`FieldMessage::Error`].
    pub fn error(mut self, err: impl Into<SharedString>) -> Self {
        self.message = Some(FieldMessage::Error(err.into()));
        self
    }
}

impl RenderOnce for FormField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let state_id = self
            .id
            .clone()
            .unwrap_or_else(|| ElementId::Name(SharedString::from(format!("ff:{}", self.label))));
        let mounted = window.use_keyed_state((state_id.clone(), "ff-mounted"), cx, |_, _| false);
        let first_frame = !*mounted.read(cx);
        if first_frame {
            mounted.update(cx, |m, _| *m = true);
        }

        let header = div()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_2)
            .child(FieldLabel::new(self.label.clone(), theme))
            .when(self.required, |row| {
                row.child(
                    div()
                        .text_size(metrics::FONT_SIZE_XS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.err)
                        .child("*"),
                )
            });

        let desc_el = self.description.clone().map(|desc| {
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .text_start(cx)
                .child(desc.clone().test_text(desc))
        });

        let last_msg = window.use_keyed_state((state_id.clone(), "ff-last-msg"), cx, |_, _| {
            None::<FieldMessage>
        });
        if let Some(ref msg) = self.message {
            last_msg.update(cx, |m, _| *m = Some(msg.clone()));
        }

        let present = self.message.is_some();
        let enter_tr = if first_frame && present {
            Transition::new(Duration::ZERO)
        } else {
            motion::transition_snap()
        };
        let presence = motion::sample_presence(
            (state_id.clone(), "ff-msg"),
            present,
            enter_tr,
            motion::transition_exit(),
            window,
            cx,
        );
        let visible_msg = self.message.clone().or_else(|| {
            presence
                .should_render()
                .then(|| last_msg.read(cx).clone())
                .flatten()
        });

        let msg_el = visible_msg.map(|msg| {
            let color = match msg {
                FieldMessage::Error(_) => theme.err,
                FieldMessage::Warn(_) => theme.warn,
                FieldMessage::Ok(_) => theme.ok,
            };
            let text = msg.shared();
            div()
                .id((state_id.clone(), "message"))
                .test_support()
                .opacity(presence.progress)
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(color)
                .text_start(cx)
                .child(text.clone().test_text(text))
        });

        let a11y_desc = match (&self.description, &self.message) {
            (Some(d), Some(m)) => Some(SharedString::from(format!("{d} {}", m.as_str()))),
            (Some(d), None) => Some(d.clone()),
            (None, Some(m)) => Some(m.shared()),
            (None, None) => None,
        };

        let body = match self.layout {
            FormFieldLayout::Vertical => div()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_6)
                .min_w_0()
                .w_full()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_2)
                        .child(header)
                        .children(desc_el),
                )
                .children(self.control)
                .children(msg_el),
            FormFieldLayout::Horizontal => div()
                .flex_row_dir(cx)
                .items_start()
                .gap(metrics::SPACE_12)
                .min_w_0()
                .w_full()
                .child(
                    div()
                        .w(self.label_width)
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_2)
                        .pt(metrics::SPACE_4)
                        .child(header)
                        .children(desc_el),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_4)
                        .children(self.control)
                        .children(msg_el),
                ),
        };

        if let Some(id) = self.id {
            body.id(id)
                .test_support()
                .when_some(a11y_desc, |el, desc| el.aria_description(desc))
                .into_any_element()
        } else {
            body.into_any_element()
        }
    }
}

/// Alias for [`FieldSet`].
pub type FieldGroup = FieldSet;

/// Groups multiple related [`FormField`]s with an optional accessible legend and description.
#[derive(IntoElement)]
pub struct FieldSet {
    id: Option<ElementId>,
    legend: Option<SharedString>,
    description: Option<SharedString>,
    theme: MonoTheme,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl_debug_non_exhaustive!(FieldSet, id, legend);

impl FieldSet {
    pub fn new(theme: MonoTheme) -> Self {
        Self {
            id: None,
            legend: None,
            description: None,
            theme,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        opt_into legend: SharedString;
        opt_into description: SharedString;
    }
}

impl_styled!(FieldSet);
impl_parent_element!(FieldSet);

impl RenderOnce for FieldSet {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let has_header = self.legend.is_some() || self.description.is_some();
        let legend_aria = self.legend.clone();
        let desc_aria = self.description.clone();
        let base = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .w_full()
            .min_w_0()
            .when(has_header, |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_2)
                        .when_some(self.legend, |el, title| {
                            el.child(
                                div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .text_start(cx)
                                    .child(title.clone().test_text(title)),
                            )
                        })
                        .when_some(self.description, |el, desc| {
                            el.child(
                                div()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_3)
                                    .text_start(cx)
                                    .child(desc.clone().test_text(desc)),
                            )
                        }),
                )
            })
            .children(self.children)
            .refine_style(&self.style);

        match self.id {
            Some(id) => base
                .id(id)
                .test_support()
                .role(Role::Group)
                .when_some(legend_aria, |el, l| el.aria_label(l))
                .when_some(desc_aria, |el, d| el.aria_description(d))
                .into_any_element(),
            None => base.into_any_element(),
        }
    }
}
