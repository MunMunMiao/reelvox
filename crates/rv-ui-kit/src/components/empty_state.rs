//! Empty panel placeholder. No slogan copy — title, description, and one action.

use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt;
use gpui_kit::component::empty::{
    Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, IntoElement, ParentElement, Rems, RenderOnce, SharedString, Styled, div, px, rems,
};

const EMPTY_ICON_PANEL: Rems = rems(24. / rv_core::REM_BASE_PX);

/// How much vertical room the empty state is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyDensity {
    Compact,
    Panel,
}

/// Centered empty state.
#[derive(IntoElement)]
pub struct EmptyState {
    id: SharedString,
    icon: IconName,
    title: SharedString,
    description: SharedString,
    action: Option<AnyElement>,
    density: EmptyDensity,
    theme: MonoTheme,
}

impl std::fmt::Debug for EmptyState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EmptyState")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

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
            icon,
            title: title.into(),
            description: description.into(),
            action: None,
            density: EmptyDensity::Panel,
            theme,
        }
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }

    pub fn density(mut self, density: EmptyDensity) -> Self {
        self.density = density;
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _window: &mut gpui_kit::Window, _cx: &mut gpui_kit::App) -> impl IntoElement {
        let (pad, gap) = match self.density {
            EmptyDensity::Compact => (metrics::SPACE_16, metrics::SPACE_6),
            EmptyDensity::Panel => (metrics::SPACE_32, metrics::SPACE_8),
        };
        div()
            .id(self.id)
            .flex()
            .flex_col()
            .size_full()
            .min_w(px(0.))
            .aria_label(self.title.clone())
            .child(
                Empty::new()
                    .rounded(metrics::RADIUS_LG)
                    .size_full()
                    .p(pad)
                    .gap(gap)
                    .header(
                        EmptyHeader::new()
                            .gap(gap)
                            .media(EmptyMedia::new().mb_0().text_color(self.theme.fg_3).child(
                                gpui_kit::component::Icon::new(self.icon).size(
                                    match self.density {
                                        EmptyDensity::Compact => metrics::ICON_SIZE_LG,
                                        EmptyDensity::Panel => EMPTY_ICON_PANEL,
                                    },
                                ),
                            ))
                            .title(
                                EmptyTitle::new()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .text_color(self.theme.fg)
                                    .child(self.title),
                            )
                            .description(
                                EmptyDescription::new()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(self.theme.fg_3)
                                    .child(self.description),
                            ),
                    )
                    .when_some(self.action, |this, action| {
                        this.content(EmptyContent::new().mt_1().child(action))
                    }),
            )
            .test_support()
    }
}
