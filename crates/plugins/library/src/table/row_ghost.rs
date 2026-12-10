use gpui_kit::{Hsla, IntoElement, ParentElement, Render, SharedString, Styled, Window, px};
use rv_ui_kit::components::SurfaceCard;
use rv_ui_kit::theme::{MonoTheme, metrics};

const ROW_GHOST_MIN_WIDTH_PX: f32 = 180.;
const ROW_GHOST_MAX_WIDTH_PX: f32 = 280.;

pub(super) struct RowDragGhost {
    pub(super) label: SharedString,
    pub(super) fg: Hsla,
    pub(super) theme: MonoTheme,
}

impl Render for RowDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        SurfaceCard::drag_ghost(self.theme)
            .id("library-row-drag-ghost")
            .min_w(px(ROW_GHOST_MIN_WIDTH_PX))
            .max_w(px(ROW_GHOST_MAX_WIDTH_PX))
            .px(metrics::SPACE_10)
            .py(metrics::SPACE_6)
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(self.fg)
            .truncate()
            .child(self.label.clone())
    }
}
