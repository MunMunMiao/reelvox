//! Left `210px` vertical scrollable DSP chain list and categorized 10-processor `添加` menu.

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div,
};
use rv_components::{
    ControlSize, Divider, InteractiveSurface, MonoButton, MonoButtonVariant, MonoDropdownButton,
    MonoMenu, MonoPopupMenuItem, MonoSubmenu, MonoSwitch, SurfaceCard,
};
use rv_core::DspProcessorKind;
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

use crate::model::{DspSharedModel, processor_row_summary, processor_title_key};

/// Pure text `添加` dropdown button (NO `+` icon and NO `+` character in the label!)
/// opening the 4-category cascading menu for all 10 [`DspProcessorKind`]s.
pub(crate) fn render_add_processor_button(
    id: &'static str,
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    variant: MonoButtonVariant,
    full_width: bool,
    theme: MonoTheme,
    cx: &App,
) -> MonoDropdownButton {
    let add_label = host.t("dsp.add", cx);
    let categories: [(
        SharedString,
        Vec<(&'static str, SharedString, DspProcessorKind)>,
    ); 4] = [
        (
            SharedString::from(host.t("dsp.cat.eqFilter", cx).to_owned()),
            vec![
                (
                    "dsp-add-parametric-eq",
                    SharedString::from(host.t("dsp.kind.parametricEq", cx).to_owned()),
                    DspProcessorKind::ParametricEq,
                ),
                (
                    "dsp-add-graphic-eq",
                    SharedString::from(host.t("dsp.kind.graphicEq", cx).to_owned()),
                    DspProcessorKind::GraphicEq,
                ),
                (
                    "dsp-add-fir-convolver",
                    SharedString::from(host.t("dsp.kind.firConvolver", cx).to_owned()),
                    DspProcessorKind::FirConvolver,
                ),
            ],
        ),
        (
            SharedString::from(host.t("dsp.cat.sampleSpace", cx).to_owned()),
            vec![
                (
                    "dsp-add-resampler",
                    SharedString::from(host.t("dsp.kind.resampler", cx).to_owned()),
                    DspProcessorKind::Resampler,
                ),
                (
                    "dsp-add-crossfeed",
                    SharedString::from(host.t("dsp.kind.crossfeed", cx).to_owned()),
                    DspProcessorKind::Crossfeed,
                ),
            ],
        ),
        (
            SharedString::from(host.t("dsp.cat.dynamicsLoudness", cx).to_owned()),
            vec![
                (
                    "dsp-add-loudness",
                    SharedString::from(host.t("dsp.kind.loudness", cx).to_owned()),
                    DspProcessorKind::Loudness,
                ),
                (
                    "dsp-add-gain-limiter",
                    SharedString::from(host.t("dsp.kind.gainLimiter", cx).to_owned()),
                    DspProcessorKind::GainLimiter,
                ),
                (
                    "dsp-add-dynamic-compressor",
                    SharedString::from(host.t("dsp.kind.dynamicCompressor", cx).to_owned()),
                    DspProcessorKind::DynamicCompressor,
                ),
            ],
        ),
        (
            SharedString::from(host.t("dsp.cat.channelTime", cx).to_owned()),
            vec![
                (
                    "dsp-add-stereo-matrix",
                    SharedString::from(host.t("dsp.kind.stereoMatrix", cx).to_owned()),
                    DspProcessorKind::StereoMatrix,
                ),
                (
                    "dsp-add-pitch-tempo",
                    SharedString::from(host.t("dsp.kind.pitchTempo", cx).to_owned()),
                    DspProcessorKind::PitchTempo,
                ),
            ],
        ),
    ];

    let mut trigger = MonoButton::new(id, add_label)
        .variant(variant)
        .size(ControlSize::Compact)
        .build(&theme, cx);
    if full_width {
        trigger = trigger.w_full();
    }
    trigger.dropdown_menu(move |menu, _, _| {
        build_categorized_add_menu(menu, &categories, &model, theme)
    })
}

fn build_categorized_add_menu(
    mut menu: MonoMenu,
    categories: &[(
        SharedString,
        Vec<(&'static str, SharedString, DspProcessorKind)>,
    ); 4],
    model: &Entity<DspSharedModel>,
    theme: MonoTheme,
) -> MonoMenu {
    for (cat_label, items) in categories {
        let mut sub = MonoSubmenu::new(cat_label.clone());
        for (item_id, item_label, kind) in items {
            let m = model.clone();
            let kind = *kind;
            sub = sub.item(
                MonoPopupMenuItem::new(*item_id, item_label.clone(), theme).on_click(
                    move |_, _, cx| {
                        m.update(cx, |state, cx| state.add_processor(kind, cx));
                    },
                ),
            );
        }
        menu = menu.submenu(sub);
    }
    menu
}

/// Renders the left vertical scrollable DSP chain list (`210px` rem-scaled).
pub(crate) fn render_chain_list(
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let snap = model.read(cx);
    let nodes = snap.workspace.nodes.clone();
    let selected_id = snap.selected_node_id.clone();
    let total = nodes.len();

    let header = div()
        .id("dsp-chain-header")
        .test_support()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .p(metrics::SPACE_8)
                .child(render_add_processor_button(
                    "dsp-add-node",
                    model.clone(),
                    host,
                    MonoButtonVariant::Secondary,
                    true,
                    theme,
                    cx,
                )),
        )
        .child(Divider::horizontal(theme));

    let move_up_tip = SharedString::from(host.t("dsp.chain.moveUp", cx));
    let move_down_tip = SharedString::from(host.t("dsp.chain.moveDown", cx));
    let toggle_tip = SharedString::from(host.t("dsp.chain.toggleNode", cx));
    let delete_tip = SharedString::from(host.t("dsp.chain.deleteNode", cx));

    let rows: Vec<AnyElement> = nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| {
            let node_id = node.id.clone();
            let is_selected = selected_id.as_deref() == Some(node_id.as_str());
            let title = host.t(processor_title_key(node.kind()), cx).to_owned();
            let summary = processor_row_summary(&node.processor, host, cx);
            let enabled = node.enabled;

            let m_select = model.clone();
            let select_id = node_id.clone();
            let m_up = model.clone();
            let up_id = node_id.clone();
            let m_down = model.clone();
            let down_id = node_id.clone();
            let m_toggle = model.clone();
            let toggle_id = node_id.clone();
            let m_delete = model.clone();
            let del_id = node_id;

            let card = if is_selected {
                SurfaceCard::elevated(theme)
            } else {
                SurfaceCard::subtle(theme)
            };

            card.id(SharedString::from(format!("dsp-chain-row-{idx}")))
                .w_full()
                .p(metrics::SPACE_6)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_4)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex_row_dir(cx)
                        .items_center()
                        .justify_between()
                        .gap(metrics::SPACE_4)
                        .child(
                            InteractiveSurface::new(
                                SharedString::from(format!("dsp-node-select-{idx}")),
                                theme,
                            )
                            .accessibility_label(title.clone())
                            .rounded(metrics::RADIUS_SM)
                            .hover(|s| s.bg(theme.surface_menu_hover))
                            .active(|s| s.bg(theme.surface_button_active))
                            .on_press(move |_, cx| {
                                let target = select_id.clone();
                                m_select.update(cx, |state, cx| {
                                    state.select_node(Some(target), cx);
                                });
                            })
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(metrics::SPACE_2)
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex_row_dir(cx)
                                            .items_center()
                                            .gap(metrics::SPACE_4)
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_features(tabular_font_features())
                                                    .text_size(metrics::FONT_SIZE_2XS)
                                                    .text_color(theme.fg_3)
                                                    .child(format!("{:02}", idx + 1)),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(metrics::FONT_SIZE_XS)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if enabled {
                                                        theme.fg
                                                    } else {
                                                        theme.fg_3
                                                    })
                                                    .child(title),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(metrics::FONT_SIZE_2XS)
                                            .text_color(theme.fg_3)
                                            .text_start(cx)
                                            .child(summary),
                                    ),
                            ),
                        )
                        .child(
                            MonoSwitch::new(
                                SharedString::from(format!("dsp-node-enable-{idx}")),
                                theme,
                            )
                            .checked(enabled)
                            .accessibility_label(toggle_tip.clone())
                            .on_change(move |_, _, cx| {
                                let target = toggle_id.clone();
                                m_toggle.update(cx, |state, cx| {
                                    state.toggle_node_enabled(&target, cx);
                                });
                            }),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex_row_dir(cx)
                        .items_center()
                        .justify_end()
                        .gap(metrics::SPACE_2)
                        .child(
                            MonoButton::icon_only(
                                SharedString::from(format!("dsp-node-up-{idx}")),
                                IconName::ChevronUp,
                                move_up_tip.clone(),
                            )
                            .variant(MonoButtonVariant::Ghost)
                            .size(ControlSize::Compact)
                            .on_press(move |_, cx| {
                                let target = up_id.clone();
                                m_up.update(cx, |state, cx| state.move_node(&target, -1, cx));
                            })
                            .build(&theme, cx)
                            .disabled(idx == 0),
                        )
                        .child(
                            MonoButton::icon_only(
                                SharedString::from(format!("dsp-node-down-{idx}")),
                                IconName::ChevronDown,
                                move_down_tip.clone(),
                            )
                            .variant(MonoButtonVariant::Ghost)
                            .size(ControlSize::Compact)
                            .on_press(move |_, cx| {
                                let target = down_id.clone();
                                m_down.update(cx, |state, cx| state.move_node(&target, 1, cx));
                            })
                            .build(&theme, cx)
                            .disabled(idx + 1 >= total),
                        )
                        .child(
                            MonoButton::icon_only(
                                SharedString::from(format!("dsp-node-delete-{idx}")),
                                IconName::Trash,
                                delete_tip.clone(),
                            )
                            .variant(MonoButtonVariant::DangerGhost)
                            .size(ControlSize::Compact)
                            .on_press(move |_, cx| {
                                let target = del_id.clone();
                                m_delete.update(cx, |state, cx| state.remove_node(&target, cx));
                            })
                            .build(&theme, cx),
                        ),
                )
                .into_any_element()
        })
        .collect();

    div()
        .id("dsp-chain-column")
        .test_support()
        .size_full()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(if nodes.is_empty() {
            div()
                .id("dsp-chain-empty")
                .test_support()
                .flex_1()
                .min_h_0()
                .px(metrics::SPACE_10)
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .child(SharedString::from(host.t("dsp.empty.chainShort", cx)))
                .into_any_element()
        } else {
            div()
                .id("dsp-chain-scroll")
                .test_support()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(metrics::SPACE_6)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_6)
                .children(rows)
                .into_any_element()
        })
        .into_any_element()
}
