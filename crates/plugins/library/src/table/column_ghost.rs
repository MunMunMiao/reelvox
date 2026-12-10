use gpui_kit::{Hsla, IntoElement, ParentElement, Render, SharedString, Styled, Window, px};
use rv_ui_kit::components::SurfaceCard;
use rv_ui_kit::theme::{MonoTheme, metrics};

const GHOST_WIDTH_PX: f32 = 160.;

pub(super) struct ColumnDragGhost {
    pub(super) label: SharedString,
    pub(super) fg: Hsla,
    pub(super) theme: MonoTheme,
}

impl Render for ColumnDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        SurfaceCard::drag_ghost(self.theme)
            .id("library-column-drag-ghost")
            .w(px(GHOST_WIDTH_PX))
            .px(metrics::SPACE_10)
            .py(metrics::SPACE_4)
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(self.fg)
            .truncate()
            .child(self.label.clone())
    }
}
