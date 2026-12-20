//! Pure-GPUI empty panel placeholder with [`EmptyMedia`], [`EmptySurface`], shortcut hints,
//! and single or multi-action layouts.

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt, TestTextExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, FontWeight, IntoElement, ParentElement, Pixels, RenderOnce, SharedString, Styled,
    TextAlign, div, px,
};

use super::chrome::{IconTile, IconTileSize};
use super::kbd::MonoKbd;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::theme::{MonoTheme, metrics};

const DASHED_BORDER_PX: Pixels = px(1.5);

/// How much vertical room the empty state is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyDensity {
    Compact,
    Panel,
}

/// Visual media slot at the top of [`EmptyState`].
pub enum EmptyMedia {
    Icon(IconName),
    Tile(IconName),
    Custom(AnyElement),
}

impl std::fmt::Debug for EmptyMedia {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Icon(name) => f.debug_tuple("Icon").field(name).finish(),
            Self::Tile(name) => f.debug_tuple("Tile").field(name).finish(),
            Self::Custom(_) => f.debug_tuple("Custom").field(&"<element>").finish(),
        }
    }
}

/// Container surface style around [`EmptyState`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmptySurface {
    #[default]
    Bare,
    Card,
    Dashed,
}

/// Centered archival empty state.
#[derive(IntoElement)]
pub struct EmptyState {
    id: SharedString,
    media: EmptyMedia,
    surface: EmptySurface,
    title: SharedString,
    description: SharedString,
    shortcut_hint: Option<SharedString>,
    actions: Vec<AnyElement>,
    density: EmptyDensity,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(EmptyState, id, surface);

impl EmptyState {
    pub fn new(
        id: impl Into<SharedString>,
        icon: IconName,
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            media: EmptyMedia::Icon(icon),
            surface: EmptySurface::Bare,
            title: title.into(),
            description: description.into(),
            shortcut_hint: None,
            actions: Vec::new(),
            density: EmptyDensity::Panel,
            theme,
        }
    }

    builder_setters! {
        media: EmptyMedia;
        surface: EmptySurface;
        density: EmptyDensity;
        opt_into shortcut_hint: SharedString;
    }

    /// Primary action slot (replaces any prior primary action or adds when called).
    pub fn action(mut self, action: impl IntoElement) -> Self {
        if self.actions.is_empty() {
            self.actions.push(action.into_any_element());
        } else {
            self.actions[0] = action.into_any_element();
        }
        self
    }

    /// Appends a secondary action button beside the primary action.
    pub fn secondary_action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// Appends multiple action elements horizontally.
    pub fn actions(mut self, actions: impl IntoIterator<Item = AnyElement>) -> Self {
        self.actions.extend(actions);
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let (pad, gap, icon_size) = match self.density {
            EmptyDensity::Compact => (metrics::SPACE_16, metrics::SPACE_6, metrics::ICON_SIZE_LG),
            EmptyDensity::Panel => (metrics::SPACE_32, metrics::SPACE_8, metrics::ICON_SIZE_XL),
        };
        let theme = self.theme;
        let media_el = match self.media {
            EmptyMedia::Icon(icon) => Icon::new(icon)
                .with_size(icon_size)
                .text_color(theme.fg_3)
                .into_any_element(),
            EmptyMedia::Tile(icon) => IconTile::new(icon, theme)
                .size(IconTileSize::Lg)
                .into_any_element(),
            EmptyMedia::Custom(el) => el,
        };

        div()
            .id(self.id)
            .test_support()
            .size_full()
            .min_w(px(0.))
            .p(pad)
            .rounded(metrics::RADIUS_LG)
            .when(self.surface == EmptySurface::Card, |el| {
                el.bg(theme.surface_card_subtle)
                    .border_1()
                    .border_color(theme.card_border)
            })
            .when(self.surface == EmptySurface::Dashed, |el| {
                el.bg(theme.bg_subtle)
                    .border(DASHED_BORDER_PX)
                    .border_dashed()
                    .border_color(theme.border_strong)
            })
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(gap)
            .aria_label(self.title.clone())
            .child(media_el)
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_SM)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg)
                    .text_align(TextAlign::Center)
                    .child(self.title.clone().test_text(self.title)),
            )
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_3)
                    .text_align(TextAlign::Center)
                    .child(self.description.clone().test_text(self.description)),
            )
            .when_some(self.shortcut_hint, |this, hint| {
                this.child(
                    div()
                        .mt(metrics::SPACE_2)
                        .child(MonoKbd::from_label(hint, theme)),
                )
            })
            .when(!self.actions.is_empty(), |this| {
                this.child(
                    div()
                        .mt(metrics::SPACE_4)
                        .flex_row_dir(cx)
                        .items_center()
                        .justify_center()
                        .gap(metrics::SPACE_8)
                        .children(self.actions),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MonoButton, MonoButtonVariant};
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, Window, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct EmptyHarness {
        theme: MonoTheme,
    }

    impl Render for EmptyHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            EmptyState::new(
                "empty-lib",
                IconName::Music,
                "No tracks yet",
                "Add folders or drop audio files here.",
                self.theme,
            )
            .media(EmptyMedia::Tile(IconName::Folder))
            .surface(EmptySurface::Dashed)
            .shortcut_hint("⌘O")
            .action(
                MonoButton::new("empty-add", "Add Folder")
                    .variant(MonoButtonVariant::Primary)
                    .build(&self.theme, cx),
            )
            .secondary_action(
                MonoButton::new("empty-scan", "Rescan")
                    .variant(MonoButtonVariant::Secondary)
                    .build(&self.theme, cx),
            )
        }
    }

    #[gpui_kit::test]
    fn empty_state_renders_tile_dashed_shortcut_and_multi_actions(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(420.), px(280.))),
            |_, cx| cx.new(|_| EmptyHarness { theme }),
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("empty-lib").visible());
            assert!(window.find("empty-add").visible());
            assert!(window.find("empty-scan").visible());
            assert!(texts(window).iter().any(|t| t.text() == "No tracks yet"));
            assert!(texts(window).iter().any(|t| t.text() == "⌘O"));
        })
        .unwrap();
    }
}
