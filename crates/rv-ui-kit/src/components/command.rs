//! [`MonoCommand`]: command palette wrapper over `gpui_kit::component::command::Command`.
//!
//! Upstream `gpui-component` hardcodes `.cursor_default()` on every enabled command row
//! (macOS native menu convention). [`MonoCommandItem`] wraps every item inside an
//! edge-to-edge row container carrying `.cursor_pointer()` when enabled and
//! `.cursor_default()` when disabled, plus stable `.id(...)`, `.test_support()`,
//! `aria_label`, and `test_text` so every command palette inherits one cursor and
//! accessibility contract automatically.

use gpui_kit::base::{
    Disableable as _, LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::component::IndexPath;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, DefiniteLength, ElementId, Entity, IntoElement, ParentElement, Rems,
    RenderOnce, SharedString, Styled, Window, div, px, rems,
};
use std::fmt;
use std::rc::Rc;

/// Matches upstream `CommandState::item_row`'s `.px_2()` / `.py_1p5()` rem padding so
/// edge-to-edge pointer hit areas stay exact at any `window.rem_size()`.
const ITEM_ROW_PAD_X: Rems = rems(0.5);
const ITEM_ROW_PAD_Y: Rems = rems(0.375);

type RowRenderer = Rc<dyn Fn(&mut Window, &App) -> AnyElement>;

/// One command-palette row with built-in edge-to-edge pointer cursor and observation hooks.
pub struct MonoCommandItem {
    id: ElementId,
    label: SharedString,
    keywords: Vec<SharedString>,
    disabled: bool,
    child: Option<RowRenderer>,
}

impl fmt::Debug for MonoCommandItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MonoCommandItem")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl MonoCommandItem {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            keywords: Vec::new(),
            disabled: false,
            child: None,
        }
    }

    pub fn keywords<I, S>(mut self, keywords: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<SharedString>,
    {
        self.keywords = keywords.into_iter().map(Into::into).collect();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Custom inner row content rendered inside the pointer-aware row frame.
    pub fn child<F, E>(mut self, builder: F) -> Self
    where
        F: Fn(&mut Window, &App) -> E + 'static,
        E: IntoElement,
    {
        self.child = Some(Rc::new(move |window, cx| {
            builder(window, cx).into_any_element()
        }));
        self
    }

    fn into_base(self) -> CommandItem {
        let Self {
            id,
            label,
            keywords,
            disabled,
            child,
        } = self;
        let row_label = label.clone();
        CommandItem::new()
            .label(label)
            .keywords(keywords)
            .disabled(disabled)
            .child(move |window, cx| {
                // Upstream `CommandState::item_row` pads rows by `.px_2()` (`0.5rem`) and
                // `.py_1p5()` (`0.375rem`) and paints `.cursor_default()`. Expanding across those
                // exact `Rems` keeps row geometry identical at any `theme.font_size` / `rem_size`
                // while making the entire clickable row show `PointingHand`.
                let base = div()
                    .id(id.clone())
                    .test_support()
                    .aria_label(row_label.clone())
                    .test_text(row_label.clone())
                    .flex_1()
                    .min_w(px(0.))
                    .mx(-ITEM_ROW_PAD_X)
                    .my(-ITEM_ROW_PAD_Y)
                    .px(ITEM_ROW_PAD_X)
                    .py(ITEM_ROW_PAD_Y)
                    .when(!disabled, |this| this.cursor_pointer())
                    .when(disabled, |this| this.cursor_default())
                    .flex_row_dir(cx)
                    .items_center();
                match &child {
                    Some(render) => base.child(render(window, cx)),
                    None => base.text_sm().child(row_label.clone()),
                }
            })
    }
}

/// A labelled group of [`MonoCommandItem`] rows.
pub struct MonoCommandGroup {
    inner: CommandGroup,
}

impl Default for MonoCommandGroup {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for MonoCommandGroup {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MonoCommandGroup")
            .finish_non_exhaustive()
    }
}

impl MonoCommandGroup {
    pub fn new() -> Self {
        Self {
            inner: CommandGroup::new(),
        }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.label(label);
        self
    }

    pub fn item(mut self, item: MonoCommandItem) -> Self {
        self.inner = self.inner.item(item.into_base());
        self
    }

    pub fn items(mut self, items: impl IntoIterator<Item = MonoCommandItem>) -> Self {
        self.inner = self
            .inner
            .items(items.into_iter().map(MonoCommandItem::into_base));
        self
    }
}

/// Themed command palette built on `gpui_kit::component::command::Command`.
#[derive(IntoElement)]
pub struct MonoCommand {
    inner: Command,
}

impl fmt::Debug for MonoCommand {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MonoCommand")
            .finish_non_exhaustive()
    }
}

impl MonoCommand {
    pub fn new(state: &Entity<CommandState>) -> Self {
        Self {
            inner: Command::new(state),
        }
    }

    pub fn searchable(mut self, searchable: bool) -> Self {
        self.inner = self.inner.searchable(searchable);
        self
    }

    pub fn filterable(mut self, filterable: bool) -> Self {
        self.inner = self.inner.filterable(filterable);
        self
    }

    pub fn bordered(mut self, bordered: bool) -> Self {
        self.inner = self.inner.bordered(bordered);
        self
    }

    pub fn max_h(mut self, height: impl Into<DefiniteLength>) -> Self {
        self.inner = self.inner.max_h(height);
        self
    }

    pub fn empty<F, E>(mut self, f: F) -> Self
    where
        F: Fn(&CommandState, &mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        self.inner = self.inner.empty(f);
        self
    }

    pub fn header<F, E>(mut self, f: F) -> Self
    where
        F: Fn(&CommandState, &mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        self.inner = self.inner.header(f);
        self
    }

    pub fn footer<F, E>(mut self, f: F) -> Self
    where
        F: Fn(&CommandState, &mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        self.inner = self.inner.footer(f);
        self
    }

    pub fn item(mut self, item: MonoCommandItem) -> Self {
        self.inner = self.inner.item(item.into_base());
        self
    }

    pub fn group(mut self, group: MonoCommandGroup) -> Self {
        self.inner = self.inner.group(group.inner);
        self
    }

    pub fn on_confirm<F>(mut self, callback: F) -> Self
    where
        F: Fn(IndexPath, &mut Window, &mut App) + 'static,
    {
        self.inner = self.inner.on_confirm(callback);
        self
    }

    pub fn on_select<F>(mut self, callback: F) -> Self
    where
        F: Fn(IndexPath, &mut Window, &mut App) + 'static,
    {
        self.inner = self.inner.on_select(callback);
        self
    }

    pub fn on_cancel<F>(mut self, callback: F) -> Self
    where
        F: Fn(&mut Window, &mut App) + 'static,
    {
        self.inner = self.inner.on_cancel(callback);
        self
    }
}

impl RenderOnce for MonoCommand {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, MouseMoveEvent, PlatformInput, Render, TestAppContext, point, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;

    struct CommandHarness {
        state: Entity<CommandState>,
        confirmed: Rc<Cell<Option<IndexPath>>>,
    }

    impl Render for CommandHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let confirmed = Rc::clone(&self.confirmed);
            div().size_full().child(
                MonoCommand::new(&self.state)
                    .searchable(false)
                    .filterable(false)
                    .bordered(false)
                    .group(
                        MonoCommandGroup::new()
                            .label("ACTIONS")
                            .item(MonoCommandItem::new("cmd-enabled", "Open library"))
                            .item(
                                MonoCommandItem::new("cmd-disabled", "Unavailable").disabled(true),
                            ),
                    )
                    .on_confirm(move |ix, _, _| confirmed.set(Some(ix))),
            )
        }
    }

    #[gpui_kit::test]
    fn command_rows_show_pointing_hand_when_enabled_and_default_when_disabled(
        cx: &mut TestAppContext,
    ) {
        let confirmed = Rc::new(Cell::new(None));
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = crate::test_support::open_test_window(
            cx,
            Some(size(px(420.), px(260.))),
            |window, cx| {
                let state = cx.new(|cx| CommandState::new(window, cx));
                let confirmed = Rc::clone(&confirmed);
                cx.new(|_| CommandHarness { state, confirmed })
            },
        );

        let cursor_at = |cx: &mut TestAppContext, pos: gpui_kit::Point<gpui_kit::Pixels>| {
            cx.update_window(window, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: pos,
                        ..Default::default()
                    }),
                    cx,
                );
                window.render_frame(cx);
            })
            .expect("move pointer");
            cx.update(|cx| {
                cx.debug_state()["windows"][0]["cursor_style"]
                    .as_str()
                    .map(str::to_owned)
            })
        };

        let (enabled_bounds, disabled_bounds) = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                (
                    window.find("cmd-enabled").bounds(),
                    window.find("cmd-disabled").bounds(),
                )
            })
            .expect("measure rows");

        assert_eq!(
            cursor_at(cx, enabled_bounds.center()).as_deref(),
            Some("PointingHand"),
            "enabled command row center must show PointingHand"
        );
        assert_eq!(
            cursor_at(
                cx,
                point(enabled_bounds.center().x, enabled_bounds.top() + px(1.))
            )
            .as_deref(),
            Some("PointingHand"),
            "enabled command row top edge must show PointingHand"
        );
        assert_ne!(
            cursor_at(cx, disabled_bounds.center()).as_deref(),
            Some("PointingHand"),
            "disabled command row must not show PointingHand"
        );

        cx.update_window(window, |_, window, cx| {
            window.click("cmd-enabled", cx);
            window.render_frame(cx);
        })
        .expect("click enabled row");
        assert_eq!(confirmed.get(), Some(IndexPath::new(0).section(0)));
    }
}
