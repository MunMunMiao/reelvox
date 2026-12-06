//! Section and form chrome: [`SectionHeader`], [`FieldRow`], [`FieldLabel`] and [`Panel`].
//!
//! Settings pages and dock-tool panes compose their forms from these instead of restyling
//! `div()`s per page, so headings, labelled rows and inset cards share one geometry, one
//! accessibility contract (`Role::Group` rows named by their label and described by their
//! hint) and one RTL behaviour.

use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::base::{LogicalStyledExt as _, StyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, FontWeight, IntoElement, ParentElement, RenderOnce, Role,
    SharedString, StyleRefinement, Styled, Window, div, px,
};

/// A field row keeps at least this much room for its label before the control wraps below.
const FIELD_LABEL_MIN_W: gpui_kit::Pixels = px(180.);

/// Attach `text` as a synthetic `Role::Label` description of the node being built.
pub fn describe(builder: &mut gpui_kit::A11ySubtreeBuilder, text: impl Into<String>) {
    let id = builder.synthetic_node_id("description");
    let mut description = gpui_kit::accesskit::Node::new(Role::Label);
    description.set_label(text.into());
    if builder.push_child(id, description) {
        builder.parent_node().set_described_by(vec![id]);
    }
}

/// Heading above a group of [`FieldRow`]s. `highlighted` paints the search-jump target.
#[derive(Debug, IntoElement)]
pub struct SectionHeader {
    id: SharedString,
    title: SharedString,
    highlighted: bool,
    theme: MonoTheme,
}

impl SectionHeader {
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            highlighted: false,
            theme,
        }
    }

    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }
}

impl RenderOnce for SectionHeader {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id(self.id)
            .flex_shrink_0()
            .pt(metrics::SPACE_20)
            .pb(metrics::SPACE_6)
            .px(metrics::SPACE_24)
            .text_size(metrics::FONT_SIZE_LG)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.fg)
            .when(self.highlighted, |this| {
                this.bg(theme.accent_soft).rounded(px(theme.radius_md))
            })
            .child(self.title.clone().test_text(self.title.clone()))
            .aria_label(self.title)
            .test_support()
    }
}

/// Labelled row: title and optional hint on the start side, the control on the end side,
/// wrapping the control below the label when the row is narrow. The row is a `Role::Group`
/// named by its title and described by its hint.
#[derive(IntoElement)]
pub struct FieldRow {
    id: SharedString,
    title: SharedString,
    hint: Option<SharedString>,
    highlighted: bool,
    control: Option<AnyElement>,
    theme: MonoTheme,
}

impl std::fmt::Debug for FieldRow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FieldRow")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl FieldRow {
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            hint: None,
            highlighted: false,
            control: None,
            theme,
        }
    }

    pub fn hint(mut self, hint: Option<SharedString>) -> Self {
        self.hint = hint;
        self
    }

    /// Paint the search-jump highlight.
    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }

    pub fn control(mut self, control: impl IntoElement) -> Self {
        self.control = Some(control.into_any_element());
        self
    }
}

impl RenderOnce for FieldRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let title = self.title;
        let hint = self.hint;
        div()
            .id(self.id)
            .flex_shrink_0()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_x(metrics::SPACE_16)
            .gap_y(metrics::SPACE_8)
            .px(metrics::SPACE_24)
            .py(metrics::SPACE_14)
            .bg(if self.highlighted {
                theme.accent_soft
            } else {
                gpui_kit::transparent_black()
            })
            .border_b(px(1.))
            .border_color(if self.highlighted {
                theme.accent
            } else {
                theme.border
            })
            .role(Role::Group)
            .aria_label(title.clone())
            .when_some(hint.clone(), |row, hint| {
                row.aria_description(hint.clone())
                    .a11y_synthetic_children(move |builder| describe(builder, hint.to_string()))
            })
            .child(
                div()
                    .flex_1()
                    .min_w(FIELD_LABEL_MIN_W)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_start(cx)
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_MD)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg)
                            .child(title.clone().test_text(title)),
                    )
                    .children(hint.map(|hint| {
                        div()
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(if self.highlighted {
                                theme.fg_2
                            } else {
                                theme.fg_3
                            })
                            .child(hint.clone().test_text(hint))
                    })),
            )
            .child(div().flex_shrink_0().children(self.control))
            .test_support()
    }
}

/// Small secondary label above a stacked form control (or a hint below it). With an id it
/// is an observable, named element; without one it is plain painted text.
#[derive(Debug, IntoElement)]
pub struct FieldLabel {
    id: Option<ElementId>,
    label: SharedString,
    theme: MonoTheme,
}

impl FieldLabel {
    pub fn new(label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: None,
            label: label.into(),
            theme,
        }
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }
}

impl RenderOnce for FieldLabel {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let label = div()
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(self.theme.fg_2);
        let text = self.label.clone().test_text(self.label.clone());
        match self.id {
            Some(id) => label
                .id(id)
                .aria_label(self.label)
                .child(text)
                .test_support()
                .into_any_element(),
            None => label.child(text).into_any_element(),
        }
    }
}

/// Inset card: subtle fill, 1 px border, `RADIUS_MD`, `SPACE_12` padding and a column of
/// children `SPACE_8` apart. Used for metadata blocks, previews and status summaries.
#[derive(IntoElement)]
pub struct Panel {
    id: Option<ElementId>,
    aria_label: Option<SharedString>,
    theme: MonoTheme,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl std::fmt::Debug for Panel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Panel")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Panel {
    pub fn new(theme: MonoTheme) -> Self {
        Self {
            id: None,
            aria_label: None,
            theme,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    /// Observable id (the panel becomes a test-addressable element).
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Accessible name summarizing the panel; requires [`Self::id`].
    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }
}

impl ParentElement for Panel {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Styled for Panel {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Panel {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(metrics::RADIUS_MD)
            .bg(if theme.is_dark {
                theme.bg_subtle
            } else {
                theme.bg_elev
            })
            .border_1()
            .border_color(theme.border_strong)
            .refine_style(&self.style)
            .children(self.children);
        match self.id {
            Some(id) => panel
                .id(id)
                .when_some(self.aria_label, |panel, label| panel.aria_label(label))
                .test_support()
                .into_any_element(),
            None => panel.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, Context, Render, TestAppContext, size};
    use rv_core::{Locale, ThemePreference};

    struct FormHarness(MonoTheme);

    impl Render for FormHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = self.0;
            div()
                .id("form-root")
                .size_full()
                .flex()
                .flex_col()
                .child(SectionHeader::new("form-section", "Library", theme).highlighted(true))
                .child(
                    FieldRow::new("form-row", "Watch folders", theme)
                        .hint(Some("Rescan when files change".into()))
                        .control(
                            div()
                                .id("form-control")
                                .w(px(60.))
                                .h(px(20.))
                                .test_support(),
                        ),
                )
                .child(
                    Panel::new(theme)
                        .id("form-panel")
                        .aria_label("Summary")
                        .child(FieldLabel::new("Name", theme).id("form-label"))
                        .child(FieldLabel::new("Plain hint", theme)),
                )
        }
    }

    fn open(cx: &mut TestAppContext, locale: Locale) -> AnyWindowHandle {
        let theme = MonoTheme::resolve(ThemePreference::Dark, true);
        let (window, _) = cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(ThemePreference::Dark, locale, true, cx);
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                        gpui_kit::Point::default(),
                        size(px(560.), px(320.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| FormHarness(theme)),
            )
            .expect("open form window")
        });
        window
    }

    fn painted(window: &Window, text: &str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        texts(window)
            .into_iter()
            .find(|painted| painted.text() == text)
            .unwrap_or_else(|| panic!("`{text}` is painted"))
            .bounds()
    }

    #[gpui_kit::test]
    fn field_row_is_a_named_described_group_and_paints_every_label(cx: &mut TestAppContext) {
        let window = open(cx, Locale::EnUs);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let row = window.find("form-row");
            assert_eq!(row.role(), Some(Role::Group));
            assert_eq!(row.label(), Some("Watch folders"));
            assert_eq!(row.description(), Some("Rescan when files change"));
            assert_eq!(window.find("form-section").label(), Some("Library"));
            assert_eq!(window.find("form-panel").label(), Some("Summary"));
            assert_eq!(window.find("form-label").label(), Some("Name"));
            for text in [
                "Library",
                "Watch folders",
                "Rescan when files change",
                "Name",
                "Plain hint",
            ] {
                painted(window, text);
            }
            let title = painted(window, "Watch folders");
            let control = window.find("form-control").bounds();
            assert!(control.left() > title.right(), "LTR: control at the end");
            assert!(
                (title.left() - row.bounds().left() - metrics::SPACE_24).abs() < px(1.),
                "LTR: label starts after the row inset"
            );
            let panel = window.find("form-panel").bounds();
            assert!(panel.contains(&painted(window, "Name").origin));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn field_row_mirrors_label_and_control_in_rtl(cx: &mut TestAppContext) {
        let window = open(cx, Locale::Ar);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let row = window.find("form-row").bounds();
            let title = painted(window, "Watch folders");
            let control = window.find("form-control").bounds();
            assert!(
                control.right() < title.left(),
                "RTL: control at the (left) end"
            );
            assert!(
                (row.right() - title.right() - metrics::SPACE_24).abs() < px(1.),
                "RTL: label hugs the right inset ({row:?} vs {title:?})"
            );
        })
        .unwrap();
    }
}
