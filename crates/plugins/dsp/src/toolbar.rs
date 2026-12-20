//! `36px` top toolbar and inline preset naming bar for `dsp.studio` and `dsp.window`.

use gpui_kit::assets::IconName;
use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Entity, IntoElement, ParentElement as _, SharedString, Styled as _, div,
};
use rv_components::{
    BadgeVariant, ControlSize, InputState, MonoButton, MonoButtonVariant, MonoInput,
    MonoPopupMenuItem, MonoSwitch, OverflowMenuButton, PaneHeader, StatusBadge, SurfaceCard,
};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::model::{DspSharedModel, PresetDialogMode};

/// Renders the unified `PaneHeader` DSP toolbar (`[Icon] DSP [MonoSwitch]` on left;
/// Bit-Perfect auto-bypass amber status pill, preset picker with `(已修改)` suffix, and
/// `•••` `OverflowMenuButton` on right).
pub(crate) fn render_toolbar(
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    is_tool_window: bool,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let snap = model.read(cx);
    let master_enabled = snap.workspace.enabled;
    let presets = snap.workspace.presets.clone();
    let selected_preset_id = snap.workspace.selected_preset_id.clone();
    let selected_preset_name = snap.selected_preset().map(|p| p.name.clone());
    let is_dirty = snap.is_preset_dirty();
    let bit_perfect_suppressed = snap.bit_perfect_suppressed();
    let chain_empty = snap.workspace.nodes.is_empty();

    let unsaved_label = host.t("dsp.preset.unsavedCustom", cx).to_owned();
    let modified_suffix = host.t("dsp.presets.modifiedSuffix", cx);
    let trigger_text = match selected_preset_name {
        Some(name) if is_dirty => format!("{name} ({modified_suffix})"),
        Some(name) => name,
        None => unsaved_label.clone(),
    };

    let save_new_empty_label = SharedString::from(host.t("dsp.presets.saveNew", cx).to_owned());
    let presets_empty_label = SharedString::from(host.t("dsp.presets.empty", cx).to_owned());
    let save_label = SharedString::from(host.t("dsp.preset.save", cx).to_owned());
    let revert_label = SharedString::from(host.t("dsp.preset.revert", cx).to_owned());
    let save_as_new_label = SharedString::from(host.t("dsp.preset.saveAsNew", cx).to_owned());
    let rename_label = SharedString::from(host.t("dsp.preset.rename", cx).to_owned());
    let delete_label = SharedString::from(host.t("dsp.preset.delete", cx).to_owned());

    let preset_model = model.clone();
    let preset_button = MonoButton::new("dsp-preset-trigger", trigger_text)
        .variant(MonoButtonVariant::Secondary)
        .size(ControlSize::Compact)
        .build(&theme, cx)
        .dropdown_caret(true)
        .dropdown_menu(move |mut menu, _, _| {
            if presets.is_empty() {
                let m = preset_model.clone();
                return menu
                    .item(
                        MonoPopupMenuItem::new(
                            "dsp-preset-save-first",
                            save_new_empty_label.clone(),
                            theme,
                        )
                        .icon(IconName::Plus)
                        .on_click(move |_, _, cx| {
                            m.update(cx, |state, cx| {
                                state.open_preset_dialog(PresetDialogMode::SaveFirst, cx);
                            });
                        }),
                    )
                    .separator()
                    .item(
                        MonoPopupMenuItem::new(
                            "dsp-preset-empty-placeholder",
                            presets_empty_label.clone(),
                            theme,
                        )
                        .disabled(true),
                    );
            }

            let m_save_as = preset_model.clone();
            menu = menu
                .item(
                    MonoPopupMenuItem::new("dsp-preset-save-as", save_as_new_label.clone(), theme)
                        .icon(IconName::Plus)
                        .on_click(move |_, _, cx| {
                            m_save_as.update(cx, |state, cx| {
                                state.open_preset_dialog(PresetDialogMode::SaveAsNew, cx);
                            });
                        }),
                )
                .separator();

            for (idx, preset) in presets.iter().enumerate() {
                let id = preset.id.clone();
                let checked = selected_preset_id.as_deref() == Some(id.as_str());
                let m = preset_model.clone();
                menu = menu.item(
                    MonoPopupMenuItem::new(
                        SharedString::from(format!("dsp-preset-item-{idx}")),
                        preset.name.clone(),
                        theme,
                    )
                    .checked(checked)
                    .on_click(move |_, _, cx| {
                        m.update(cx, |state, cx| state.load_preset(&id, cx));
                    }),
                );
            }

            if let Some(sel_id) = selected_preset_id.clone() {
                menu = menu.separator();
                if is_dirty {
                    let m_save = preset_model.clone();
                    let m_revert = preset_model.clone();
                    menu = menu
                        .item(
                            MonoPopupMenuItem::new("dsp-preset-save", save_label.clone(), theme)
                                .on_click(move |_, _, cx| {
                                    m_save.update(cx, |state, cx| state.save_selected_preset(cx));
                                }),
                        )
                        .item(
                            MonoPopupMenuItem::new(
                                "dsp-preset-revert",
                                revert_label.clone(),
                                theme,
                            )
                            .on_click(move |_, _, cx| {
                                m_revert.update(cx, |state, cx| state.revert_selected_preset(cx));
                            }),
                        );
                }
                let m_rename = preset_model.clone();
                let m_delete = preset_model.clone();
                menu = menu
                    .item(
                        MonoPopupMenuItem::new("dsp-preset-rename", rename_label.clone(), theme)
                            .on_click(move |_, _, cx| {
                                let pid = sel_id.clone();
                                m_rename.update(cx, |state, cx| {
                                    state.open_preset_dialog(
                                        PresetDialogMode::Rename { preset_id: pid },
                                        cx,
                                    );
                                });
                            }),
                    )
                    .item(
                        MonoPopupMenuItem::new("dsp-preset-delete", delete_label.clone(), theme)
                            .on_click(move |_, _, cx| {
                                m_delete.update(cx, |state, cx| state.delete_selected_preset(cx));
                            }),
                    );
            }
            menu
        });

    let reset_clip_label = SharedString::from(host.t("dsp.menu.resetClipping", cx).to_owned());
    let clear_chain_label = SharedString::from(host.t("dsp.menu.clearChain", cx).to_owned());
    let open_window_label = SharedString::from(host.t("dsp.menu.openWindow", cx).to_owned());
    let overflow_model = model.clone();
    let overflow_host = host.clone();
    let overflow = OverflowMenuButton::new(
        "dsp-overflow-menu",
        host.t("dsp.menu.more", cx),
        theme,
        move |mut menu, _, _| {
            let m_clip = overflow_model.clone();
            let m_clear = overflow_model.clone();
            menu = menu
                .item(
                    MonoPopupMenuItem::new(
                        "dsp-menu-reset-clipping",
                        reset_clip_label.clone(),
                        theme,
                    )
                    .on_click(move |_, _, cx| {
                        m_clip.update(cx, |state, cx| state.reset_clipping(cx));
                    }),
                )
                .item(
                    MonoPopupMenuItem::new(
                        "dsp-menu-clear-chain",
                        clear_chain_label.clone(),
                        theme,
                    )
                    .disabled(chain_empty)
                    .on_click(move |_, _, cx| {
                        m_clear.update(cx, |state, cx| state.clear_chain(cx));
                    }),
                );
            if !is_tool_window {
                let h = overflow_host.clone();
                menu = menu.separator().item(
                    MonoPopupMenuItem::new(
                        "dsp-menu-open-window",
                        open_window_label.clone(),
                        theme,
                    )
                    .on_click(move |_, _, cx| {
                        h.services().open_tool_window_entry(crate::WINDOW_ID, cx);
                    }),
                );
            }
            menu
        },
    );

    let master_model = model;
    PaneHeader::new("dsp-toolbar", theme)
        .icon(IconName::SlidersHorizontal)
        .title(host.t("dsp.name", cx))
        .leading(
            MonoSwitch::new("dsp-master-switch", theme)
                .checked(master_enabled)
                .accessibility_label(host.t("dsp.master.switch", cx))
                .on_change(move |enabled, _, cx| {
                    master_model.update(cx, |state, cx| {
                        state.set_master_enabled(*enabled, cx);
                    });
                }),
        )
        .when(bit_perfect_suppressed, |bar| {
            bar.trailing(
                StatusBadge::new(
                    "dsp-bitperfect-badge",
                    host.t("dsp.bypass.bitPerfectBanner", cx),
                    BadgeVariant::Warn,
                    theme,
                )
                .icon(IconName::TriangleAlert),
            )
        })
        .trailing(preset_button)
        .trailing(overflow)
        .into_any_element()
}

/// Renders the compact inline preset name prompt strip below the toolbar when active.
pub(crate) fn render_preset_name_bar(
    model: Entity<DspSharedModel>,
    preset_input: &Entity<InputState>,
    host: &PluginHost,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let confirm_input = preset_input.clone();
    let confirm_model = model.clone();
    let cancel_model = model;

    div()
        .w_full()
        .flex_shrink_0()
        .px(metrics::SPACE_10)
        .pt(metrics::SPACE_6)
        .child(
            SurfaceCard::elevated(theme)
                .id("dsp-preset-dialog")
                .w_full()
                .px(metrics::SPACE_10)
                .py(metrics::SPACE_6)
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_6)
                .child(
                    MonoInput::new(preset_input, theme)
                        .id("dsp-preset-name-input")
                        .size(ControlSize::Compact)
                        .aria_label(host.t("dsp.preset.namePlaceholder", cx))
                        .flex_1(),
                )
                .child(
                    MonoButton::new("dsp-preset-confirm", host.t("dsp.preset.confirm", cx))
                        .variant(MonoButtonVariant::Primary)
                        .size(ControlSize::Compact)
                        .on_press(move |_, cx| {
                            let name = confirm_input.read(cx).value().to_string();
                            confirm_model.update(cx, |state, cx| {
                                state.submit_preset_dialog(&name, cx);
                            });
                        })
                        .build(&theme, cx),
                )
                .child(
                    MonoButton::new("dsp-preset-cancel", host.t("dsp.preset.cancel", cx))
                        .variant(MonoButtonVariant::Ghost)
                        .size(ControlSize::Compact)
                        .on_press(move |_, cx| {
                            cancel_model.update(cx, |state, cx| {
                                state.cancel_preset_dialog(cx);
                            });
                        })
                        .build(&theme, cx),
                ),
        )
        .into_any_element()
}
