//! Preset card definitions and miniature spatial grid diagrams for Welcome Step 2.

use gpui_kit::assets::IconName;
use gpui_kit::base::LogicalStyledExt;
use gpui_kit::component::Icon;
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement, Pixels, SharedString, Styled, div, px,
};
use rv_core::{CanvasItem, GRID_COLS, GRID_ROWS, LayoutPresetId, build_preset_workspace};
use rv_ui_kit::components::{BadgeVariant, SelectableCard, StatusBadge};
use rv_ui_kit::theme::{MonoTheme, metrics};

const MINI_STAGE_W: f32 = 220.;
const MINI_STAGE_H: f32 = 128.;
const MINI_STAGE_PAD: f32 = 6.;
const MINI_STAGE_GAP: f32 = 3.;
const PRESET_CARD_MIN_W: Pixels = px(260.);

#[derive(Debug, Clone, Copy)]
pub(crate) struct PresetCardSpec {
    pub(crate) id: LayoutPresetId,
    pub(crate) control_id: &'static str,
    pub(crate) badge_id: &'static str,
    pub(crate) name_key: &'static str,
    pub(crate) desc_key: &'static str,
    pub(crate) recommended: bool,
}

pub(crate) const PRESET_CARDS: [PresetCardSpec; 4] = [
    PresetCardSpec {
        id: LayoutPresetId::ClassicWorkbench,
        control_id: "welcome-preset-classic",
        badge_id: "welcome-preset-classic-badge",
        name_key: "shell.welcome.preset.classic.name",
        desc_key: "shell.welcome.preset.classic.desc",
        recommended: true,
    },
    PresetCardSpec {
        id: LayoutPresetId::PureListening,
        control_id: "welcome-preset-pure",
        badge_id: "welcome-preset-pure-badge",
        name_key: "shell.welcome.preset.pure.name",
        desc_key: "shell.welcome.preset.pure.desc",
        recommended: false,
    },
    PresetCardSpec {
        id: LayoutPresetId::AcousticMastering,
        control_id: "welcome-preset-mastering",
        badge_id: "welcome-preset-mastering-badge",
        name_key: "shell.welcome.preset.mastering.name",
        desc_key: "shell.welcome.preset.mastering.desc",
        recommended: false,
    },
    PresetCardSpec {
        id: LayoutPresetId::Blank,
        control_id: "welcome-preset-blank",
        badge_id: "welcome-preset-blank-badge",
        name_key: "shell.welcome.preset.blank.name",
        desc_key: "shell.welcome.preset.blank.desc",
        recommended: false,
    },
];

pub(crate) fn preset_menu_id(preset: LayoutPresetId) -> &'static str {
    match preset {
        LayoutPresetId::ClassicWorkbench => "preset-menu-classic",
        LayoutPresetId::PureListening => "preset-menu-pure",
        LayoutPresetId::AcousticMastering => "preset-menu-mastering",
        LayoutPresetId::Blank => "preset-menu-blank",
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "renders one radio preset card with positional accessibility metadata"
)]
pub(crate) fn render_preset_card(
    spec: PresetCardSpec,
    index: usize,
    total: usize,
    selected: bool,
    rtl: bool,
    theme: &MonoTheme,
    t: &impl Fn(&str) -> String,
    on_select: impl Fn(LayoutPresetId, bool, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let preview = render_preset_mini_diagram(spec.id, rtl, theme);
    let title = t(spec.name_key);
    let desc = t(spec.desc_key);
    let rec_label = t("shell.welcome.preset.recommended");
    let preset_id = spec.id;
    let a11y_label = if spec.recommended {
        format!("{title} ({rec_label}) · {desc}")
    } else {
        format!("{title} · {desc}")
    };

    let mut header = div()
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex_1()
                .truncate()
                .text_size(metrics::FONT_SIZE_MD)
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(title),
        );
    if spec.recommended {
        header = header.child(
            StatusBadge::new(spec.badge_id, rec_label, BadgeVariant::Ok, *theme).into_any_element(),
        );
    }

    let on_select = std::rc::Rc::new(on_select);
    let on_click = std::rc::Rc::clone(&on_select);
    let on_dbl = std::rc::Rc::clone(&on_select);

    SelectableCard::new(spec.control_id, *theme)
        .checked(selected)
        .set_position(index + 1, total)
        .accessibility_label(SharedString::from(a11y_label))
        .radius(metrics::RADIUS_LG)
        .flex_1()
        .min_w(PRESET_CARD_MIN_W)
        .p(metrics::SPACE_12)
        .flex()
        .flex_col()
        .gap_2()
        .on_change(move |_, _, cx| {
            on_click(preset_id, false, cx);
        })
        .on_double_click(move |_, cx| {
            on_dbl(preset_id, true, cx);
        })
        .child(preview)
        .child(header)
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(desc),
        )
        .into_any_element()
}

fn render_preset_mini_diagram(preset: LayoutPresetId, rtl: bool, theme: &MonoTheme) -> AnyElement {
    let ws = build_preset_workspace(preset);
    let usable_w = MINI_STAGE_W - 2.0 * MINI_STAGE_PAD;
    let usable_h = MINI_STAGE_H - 2.0 * MINI_STAGE_PAD;
    let cell_w = usable_w / GRID_COLS as f32;
    let cell_h = usable_h / GRID_ROWS as f32;
    let half_gap = MINI_STAGE_GAP * 0.5;

    let mut stage = div()
        .relative()
        .w(px(MINI_STAGE_W))
        .h(px(MINI_STAGE_H))
        .rounded(metrics::RADIUS_MD)
        .bg(theme.bg_canvas)
        // [DOMAIN_EXCEPTION] miniature layout preset preview
        .border_1()
        .border_color(theme.border)
        .overflow_hidden();

    if ws.items.is_empty() {
        stage = stage.child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::LayoutGrid)
                        .size(metrics::ICON_SIZE_LG)
                        .text_color(theme.fg_3),
                ),
        );
    } else {
        for item in &ws.items {
            let rect = item.rect();
            let left_inset = if rect.col > 0 { half_gap } else { 0.0 };
            let right_inset = if rect.col + rect.col_span < GRID_COLS {
                half_gap
            } else {
                0.0
            };
            let top_inset = if rect.row > 0 { half_gap } else { 0.0 };
            let bottom_inset = if rect.row + rect.row_span < GRID_ROWS {
                half_gap
            } else {
                0.0
            };
            let raw_x = MINI_STAGE_PAD + rect.col as f32 * cell_w + left_inset;
            let y = MINI_STAGE_PAD + rect.row as f32 * cell_h + top_inset;
            let w = (rect.col_span as f32 * cell_w - left_inset - right_inset).max(4.0);
            let h = (rect.row_span as f32 * cell_h - top_inset - bottom_inset).max(4.0);
            let x = if rtl {
                (MINI_STAGE_W - raw_x - w).max(MINI_STAGE_PAD)
            } else {
                raw_x
            };
            let is_group = matches!(item, CanvasItem::Group { .. });
            let fill = if is_group {
                theme.accent_soft.opacity(0.45)
            } else {
                theme.bg_elev
            };
            let stroke = if is_group {
                theme.accent
            } else {
                theme.border_strong
            };
            stage = stage.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w.max(2.0)))
                    .h(px(h.max(2.0)))
                    .rounded(metrics::RADIUS_SM)
                    .bg(fill)
                    // [DOMAIN_EXCEPTION] miniature layout preset preview
                    .border_1()
                    .border_color(stroke),
            );
        }
    }

    div()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .child(stage)
        .into_any_element()
}
