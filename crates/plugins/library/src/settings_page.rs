//! 4-level Settings page (`播放列表 → 列预设`) for managing [`rv_core::ColumnPreset`] layouts.

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable as _, IntoElement, ParentElement,
    Render, ScrollHandle, SharedString, Styled, Subscription, Window, div, px,
};
use rv_components::{
    BadgeVariant, CollectionCard, CollectionToolbar, ControlSize, DetailPageScaffold, EmptyDensity,
    EntityListRow, FieldLabel, FieldRow, Icon, InputEvent, InputState, MonoButton,
    MonoButtonVariant, MonoInput, MonoSegmentedTab, MonoSegmentedTabs, ScrollArea, SettingsCard,
    StatusBadge, SurfaceCard, ToastTone, UnderlineTab,
};
use rv_core::{
    ALL_COLUMN_IDS, CORE_COLUMN_IDS, ColumnId, ColumnPreset, ColumnWidthMode,
    CreateColumnPresetParams, UpdateColumnPresetParams, normalize_visible_columns,
};
use rv_i18n::{column_label, t, t_args};
use rv_plugin_api::pane::{fresh_input, observed_text, sync_input, watch_input};
use rv_plugin_api::settings::{SettingsPageChrome, SettingsPageView, settings_empty_state};
use rv_plugin_api::tasks::spawn_blocking;
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

const FILTER_INPUT_WIDTH_PX: f32 = 216.;
const NAME_INPUT_WIDTH_PX: f32 = 240.;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PresetDetailTab {
    #[default]
    Basic,
    Columns,
}

impl PresetDetailTab {
    const fn index(self) -> usize {
        match self {
            Self::Basic => 0,
            Self::Columns => 1,
        }
    }

    const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Columns,
            _ => Self::Basic,
        }
    }
}

/// Interactive 4-level settings view for `播放列表 → 列预设` (`("library", "presets")`).
pub struct ColumnPresetsSettingsView {
    host: PluginHost,
    presets: Vec<ColumnPreset>,
    selected_preset_id: Option<i64>,
    detail_tab: PresetDetailTab,
    filter_input: Entity<InputState>,
    filter_query: String,
    name_input: Entity<InputState>,
    synced_name_for: Option<(i64, String)>,
    list_scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

rv_core::impl_debug_non_exhaustive!(ColumnPresetsSettingsView, selected_preset_id, detail_tab);

impl ColumnPresetsSettingsView {
    pub fn new(host: PluginHost, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = host.services().locale(cx);
        let presets = host
            .services()
            .app(cx)
            .list_column_presets_blocking()
            .unwrap_or_default();
        let filter_placeholder = t(locale, "library.presets.filterPlaceholder").to_owned();
        let filter_input = cx.new(|cx| fresh_input(filter_placeholder, window, cx));
        let name_placeholder = t(locale, "library.presets.namePlaceholder").to_owned();
        let name_input = cx.new(|cx| fresh_input(name_placeholder, window, cx));

        let filter_sub = watch_input(&filter_input, &host, cx, |this, cx| {
            let next = this.filter_input.read(cx).value().to_string();
            if this.filter_query != next {
                this.filter_query = next;
                cx.notify();
            }
        });

        let host_for_focus = host.clone();
        let input_sub =
            cx.subscribe(
                &name_input,
                move |this: &mut Self, input, event, cx| match event {
                    InputEvent::Focus => host_for_focus.services().note_text_editing(true, cx),
                    InputEvent::Blur => {
                        host_for_focus.services().note_text_editing(false, cx);
                        let value = input.read(cx).value().to_string();
                        this.commit_preset_name(value, cx);
                    }
                    InputEvent::PressEnter { .. } => {
                        let value = input.read(cx).value().to_string();
                        this.commit_preset_name(value, cx);
                    }
                    InputEvent::Change => {}
                },
            );

        let bus = host.services().events(cx);
        let bus_sub = cx.subscribe(&bus, |this, _, event, cx| {
            if matches!(
                event,
                HostEvent::PluginSettingsChanged { plugin: crate::ID }
                    | HostEvent::LibraryChanged { .. }
            ) {
                this.reload_presets(cx);
            }
        });

        Self {
            host,
            presets,
            selected_preset_id: None,
            detail_tab: PresetDetailTab::Basic,
            filter_input,
            filter_query: String::new(),
            name_input,
            synced_name_for: None,
            list_scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _subs: vec![filter_sub, input_sub, bus_sub],
        }
    }

    pub fn presets(&self) -> &[ColumnPreset] {
        &self.presets
    }

    pub fn selected_preset_id(&self) -> Option<i64> {
        self.selected_preset_id
    }

    fn selected_preset(&self) -> Option<&ColumnPreset> {
        let id = self.selected_preset_id?;
        self.presets.iter().find(|preset| preset.id == id)
    }

    fn reload_presets(&mut self, cx: &mut Context<Self>) {
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || app.list_column_presets_blocking(),
            |this, res, cx| {
                if let Ok(presets) = res {
                    this.apply_loaded_presets(presets, cx);
                }
            },
        );
    }

    fn apply_loaded_presets(&mut self, presets: Vec<ColumnPreset>, cx: &mut Context<Self>) {
        self.presets = presets;
        if let Some(selected_id) = self.selected_preset_id
            && !self.presets.iter().any(|p| p.id == selected_id)
        {
            self.selected_preset_id = None;
            self.synced_name_for = None;
        }
        cx.notify();
    }

    fn enter_detail(&mut self, preset_id: i64, cx: &mut Context<Self>) {
        if self.presets.iter().any(|p| p.id == preset_id) {
            self.selected_preset_id = Some(preset_id);
            self.detail_tab = PresetDetailTab::Basic;
            self.synced_name_for = None;
            cx.notify();
        }
    }

    pub fn exit_detail(&mut self, cx: &mut Context<Self>) {
        if self.selected_preset_id.take().is_some() {
            self.synced_name_for = None;
            cx.notify();
        }
    }

    fn next_preset_name(&self, locale: rv_core::Locale) -> String {
        let mut idx = self.presets.len() + 1;
        loop {
            let idx_str = idx.to_string();
            let candidate = t_args(
                locale,
                "library.presets.newPresetDefaultName",
                &[("index", idx_str.as_str())],
            );
            if !self
                .presets
                .iter()
                .any(|p| p.name.trim() == candidate.trim())
                || idx > 999
            {
                return candidate;
            }
            idx += 1;
        }
    }

    fn create_preset(&mut self, cx: &mut Context<Self>) {
        let locale = self.host.services().locale(cx);
        let name = self.next_preset_name(locale);
        let base_columns = self
            .presets
            .iter()
            .find(|p| p.is_default)
            .map(|p| p.columns.clone())
            .unwrap_or_else(|| CORE_COLUMN_IDS.to_vec());
        let params = CreateColumnPresetParams {
            name,
            columns: base_columns,
            width_mode: ColumnWidthMode::Adaptive,
            set_as_default: false,
        };
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || {
                let created = app.create_column_preset_blocking(&params)?;
                let all = app.list_column_presets_blocking()?;
                Ok::<_, rv_core::RpcErrorPayload>((created, all))
            },
            |this, result, cx| match result {
                Ok((created, all)) => {
                    this.presets = all;
                    this.selected_preset_id = Some(created.id);
                    this.detail_tab = PresetDetailTab::Basic;
                    this.synced_name_for = None;
                    this.host
                        .services()
                        .notify_plugin_settings_changed(crate::ID, cx);
                    cx.notify();
                }
                Err(err) => {
                    this.host
                        .services()
                        .push_toast(err.message, ToastTone::Err, cx);
                }
            },
        );
    }

    fn update_preset(&mut self, params: UpdateColumnPresetParams, cx: &mut Context<Self>) {
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || {
                app.update_column_preset_blocking(&params)?;
                app.list_column_presets_blocking()
            },
            |this, result, cx| match result {
                Ok(all) => {
                    this.synced_name_for = None;
                    this.apply_loaded_presets(all, cx);
                    this.host
                        .services()
                        .notify_plugin_settings_changed(crate::ID, cx);
                }
                Err(err) => {
                    this.host
                        .services()
                        .push_toast(err.message, ToastTone::Err, cx);
                }
            },
        );
    }

    fn delete_preset(&mut self, preset_id: i64, cx: &mut Context<Self>) {
        let locale = self.host.services().locale(cx);
        if self
            .presets
            .iter()
            .any(|p| p.id == preset_id && p.is_default)
        {
            self.host.services().push_toast(
                t(locale, "library.presets.cannotDeleteDefault").to_owned(),
                ToastTone::Warn,
                cx,
            );
            return;
        }
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || {
                app.delete_column_preset_blocking(preset_id)?;
                app.list_column_presets_blocking()
            },
            move |this, result, cx| match result {
                Ok(all) => {
                    if this.selected_preset_id == Some(preset_id) {
                        this.selected_preset_id = None;
                        this.synced_name_for = None;
                    }
                    this.apply_loaded_presets(all, cx);
                    this.host
                        .services()
                        .notify_plugin_settings_changed(crate::ID, cx);
                }
                Err(err) => {
                    this.host
                        .services()
                        .push_toast(err.message, ToastTone::Err, cx);
                }
            },
        );
    }

    fn commit_preset_name(&mut self, raw_name: String, cx: &mut Context<Self>) {
        let trimmed = raw_name.trim().to_owned();
        let Some(preset) = self.selected_preset() else {
            return;
        };
        if trimmed.is_empty() || trimmed == preset.name {
            return;
        }
        self.update_preset(
            UpdateColumnPresetParams {
                id: preset.id,
                name: Some(trimmed),
                columns: None,
                width_mode: None,
                is_default: None,
            },
            cx,
        );
    }

    fn toggle_preset_column(&mut self, col: ColumnId, cx: &mut Context<Self>) {
        let Some(preset) = self.selected_preset().cloned() else {
            return;
        };
        let mut cols = preset.columns;
        if let Some(pos) = cols.iter().position(|c| *c == col) {
            if cols.len() <= 1 {
                let locale = self.host.services().locale(cx);
                self.host.services().push_toast(
                    t(locale, "library.columns.keepOne").to_owned(),
                    ToastTone::Warn,
                    cx,
                );
                return;
            }
            cols.remove(pos);
        } else {
            cols.push(col);
        }
        let normalized = normalize_visible_columns(&cols);
        self.update_preset(
            UpdateColumnPresetParams {
                id: preset.id,
                name: None,
                columns: Some(normalized),
                width_mode: None,
                is_default: None,
            },
            cx,
        );
    }

    fn move_preset_column(&mut self, index: usize, delta: isize, cx: &mut Context<Self>) {
        let Some(preset) = self.selected_preset().cloned() else {
            return;
        };
        let mut cols = preset.columns;
        let Some(target) = index.checked_add_signed(delta).filter(|&i| i < cols.len()) else {
            return;
        };
        cols.swap(index, target);
        self.update_preset(
            UpdateColumnPresetParams {
                id: preset.id,
                name: None,
                columns: Some(cols),
                width_mode: None,
                is_default: None,
            },
            cx,
        );
    }

    fn set_preset_width_mode(&mut self, mode: ColumnWidthMode, cx: &mut Context<Self>) {
        let Some(preset) = self.selected_preset() else {
            return;
        };
        if preset.width_mode == mode {
            return;
        }
        self.update_preset(
            UpdateColumnPresetParams {
                id: preset.id,
                name: None,
                columns: None,
                width_mode: Some(mode),
                is_default: None,
            },
            cx,
        );
    }

    fn set_preset_as_default(&mut self, cx: &mut Context<Self>) {
        let Some(preset) = self.selected_preset() else {
            return;
        };
        if preset.is_default {
            return;
        }
        self.update_preset(
            UpdateColumnPresetParams {
                id: preset.id,
                name: None,
                columns: None,
                width_mode: None,
                is_default: Some(true),
            },
            cx,
        );
    }

    fn width_mode_label(locale: rv_core::Locale, mode: ColumnWidthMode) -> &'static str {
        match mode {
            ColumnWidthMode::Adaptive => t(locale, "settings.columns.adaptive"),
            ColumnWidthMode::Fixed => t(locale, "settings.columns.fixed"),
        }
    }

    fn render_master_list(
        &self,
        locale: rv_core::Locale,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view_add = cx.entity();
        let filter_label = t(locale, "library.presets.filterPlaceholder").to_owned();
        let filter_box = MonoInput::new(&self.filter_input, theme)
            .id("library-presets-filter-input")
            .size(ControlSize::Default)
            .prefix(Icon::new(IconName::Search).small().text_color(theme.fg_3))
            .cleanable(true)
            .aria_label(filter_label)
            .w(px(FILTER_INPUT_WIDTH_PX));
        let header = CollectionToolbar::new(
            "library-presets-toolbar",
            "library-presets-primary-add",
            t(locale, "settings.columns.addPreset"),
            theme,
        )
        .on_add(move |_, _, cx| {
            view_add.update(cx, |this, cx| this.create_preset(cx));
        })
        .trailing(filter_box);

        let query = self.filter_query.trim().to_lowercase();
        let filtered: Vec<&ColumnPreset> = self
            .presets
            .iter()
            .filter(|preset| {
                if query.is_empty() {
                    return true;
                }
                preset.name.to_lowercase().contains(&query)
                    || preset
                        .columns
                        .iter()
                        .any(|col| column_label(locale, *col).to_lowercase().contains(&query))
            })
            .collect();

        let body = if filtered.is_empty() {
            settings_empty_state(
                "library-presets-empty",
                IconName::Columns3,
                t(locale, "library.empty.columnPreset"),
                "",
                EmptyDensity::Compact,
                theme,
            )
        } else {
            let can_delete_any = self.presets.len() > 1;
            let mut card = CollectionCard::new("library-presets-card", theme);
            for preset in filtered {
                let preset_id = preset.id;
                let cols_summary: String = preset
                    .columns
                    .iter()
                    .map(|col| column_label(locale, *col))
                    .collect::<Vec<_>>()
                    .join(" · ");
                let count_str = preset.columns.len().to_string();
                let count_label = t_args(
                    locale,
                    "library.presets.columnCount",
                    &[("count", count_str.as_str())],
                );
                let width_label = Self::width_mode_label(locale, preset.width_mode);

                let meta_badges = div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_6)
                    .child(StatusBadge::new(
                        SharedString::from(format!("library-preset-mode-badge-{preset_id}")),
                        width_label,
                        BadgeVariant::Neutral,
                        theme,
                    ))
                    .child(StatusBadge::new(
                        SharedString::from(format!("library-preset-count-badge-{preset_id}")),
                        count_label,
                        BadgeVariant::Neutral,
                        theme,
                    ));

                let view_del = cx.entity();
                let del_disabled = preset.is_default || !can_delete_any;
                let del_label = t(locale, "library.presets.deleteConfirm").to_owned();
                let del_btn = MonoButton::icon_only(
                    SharedString::from(format!("library-preset-delete-{preset_id}")),
                    IconName::Trash,
                    del_label.clone(),
                )
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .disabled(del_disabled)
                .accessibility_label(del_label)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view_del.update(cx, |this, cx| this.delete_preset(preset_id, cx));
                });

                let view_select = cx.entity();
                let mut row = EntityListRow::new(
                    SharedString::from(format!("library-preset-row-{preset_id}")),
                    preset.name.clone(),
                    theme,
                )
                .icon(IconName::Columns3)
                .subtitle(cols_summary)
                .title_indicator(meta_badges)
                .trailing(del_btn)
                .on_click(move |_, _, cx| {
                    view_select.update(cx, |this, cx| this.enter_detail(preset_id, cx));
                });
                if preset.is_default {
                    row = row.title_badge(StatusBadge::new(
                        SharedString::from(format!("library-preset-default-badge-{preset_id}")),
                        t(locale, "library.presets.defaultBadge"),
                        BadgeVariant::Neutral,
                        theme,
                    ));
                }
                card = card.row(row);
            }
            card.into_any_element()
        };

        div()
            .id("library-presets-master")
            .test_support()
            .size_full()
            .min_h(px(0.))
            .min_w(px(0.))
            .flex()
            .flex_col()
            .child(header)
            .child(
                ScrollArea::new("library-presets-list-scroll", self.list_scroll.clone())
                    .scrollbar_id("library-presets-list-scrollbar")
                    .theme(theme)
                    .child(body),
            )
            .into_any_element()
    }

    fn render_detail(
        &self,
        preset: &ColumnPreset,
        locale: rv_core::Locale,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let preset_id = preset.id;
        let view_back = cx.entity();
        let view_default = cx.entity();
        let view_del = cx.entity();
        let view_save = cx.entity();
        let view_tabs = cx.entity();
        let del_disabled = preset.is_default || self.presets.len() <= 1;

        let content = match self.detail_tab {
            PresetDetailTab::Basic => self.render_basic_tab(preset, locale, theme, cx),
            PresetDetailTab::Columns => self.render_columns_tab(preset, locale, theme, cx),
        };

        let back_label = t(locale, "library.presets.back")
            .trim_start_matches(['←', '→', ' '])
            .to_owned();

        let mut scaffold = DetailPageScaffold::new(
            SharedString::from(format!("library-preset-detail-{preset_id}")),
            "library-presets-back",
            back_label,
            preset.name.clone(),
            "library-preset-detail-scroll",
            self.detail_scroll.clone(),
            theme,
        )
        .icon(IconName::Columns3)
        .on_back(move |_, _, cx| {
            view_back.update(cx, |this, cx| this.exit_detail(cx));
        });

        if preset.is_default {
            scaffold = scaffold.title_badge(StatusBadge::new(
                "library-preset-detail-default-badge",
                t(locale, "library.presets.defaultBadge"),
                BadgeVariant::Neutral,
                theme,
            ));
        } else {
            scaffold = scaffold.header_action(
                MonoButton::new(
                    "library-preset-set-default",
                    t(locale, "library.presets.setDefaultShort"),
                )
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    view_default.update(cx, |this, cx| this.set_preset_as_default(cx));
                }),
            );
        }

        scaffold
            .header_action(
                MonoButton::new(
                    "library-preset-detail-delete",
                    t(locale, "library.presets.delete"),
                )
                .variant(MonoButtonVariant::DangerGhost)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .disabled(del_disabled)
                .on_click(move |_, _, cx| {
                    view_del.update(cx, |this, cx| this.delete_preset(preset_id, cx));
                }),
            )
            .header_action(
                MonoButton::new(
                    "library-preset-detail-save",
                    t(locale, "library.presets.save"),
                )
                .variant(MonoButtonVariant::Primary)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    view_save.update(cx, |this, cx| {
                        let val = this.name_input.read(cx).value().to_string();
                        this.commit_preset_name(val, cx);
                    });
                }),
            )
            .tabs(
                "library-preset-detail-tabs",
                vec![
                    UnderlineTab::new(
                        "library-preset-tab-basic",
                        t(locale, "settings.columns.tabBasic"),
                    ),
                    UnderlineTab::new(
                        "library-preset-tab-columns",
                        t(locale, "settings.columns.tabColumns"),
                    ),
                ],
                self.detail_tab.index(),
                move |ix, _, cx| {
                    view_tabs.update(cx, |this, cx| {
                        this.detail_tab = PresetDetailTab::from_index(ix);
                        cx.notify();
                    });
                },
            )
            .body_child(content)
            .into_any_element()
    }

    fn render_basic_tab(
        &self,
        preset: &ColumnPreset,
        locale: rv_core::Locale,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name_label = t(locale, "library.presets.nameLabel").to_owned();
        let name_row = FieldRow::new("library-preset-name-row", format!("{name_label} *"), theme)
            .control(
                MonoInput::new(&self.name_input, theme)
                    .id("library-preset-name-input")
                    .size(ControlSize::Default)
                    .aria_label(name_label)
                    .w(px(NAME_INPUT_WIDTH_PX)),
            );

        let view_mode = cx.entity();
        let width_tabs = MonoSegmentedTabs::new("library-preset-width-mode-group", theme)
            .accessibility_label(t(locale, "settings.columns.widthMode"))
            .size(ControlSize::Default)
            .selected_index(match preset.width_mode {
                ColumnWidthMode::Adaptive => 0,
                ColumnWidthMode::Fixed => 1,
            })
            .tabs(vec![
                MonoSegmentedTab::new(t(locale, "settings.columns.adaptive"))
                    .id("library-preset-width-adaptive"),
                MonoSegmentedTab::new(t(locale, "settings.columns.fixed"))
                    .id("library-preset-width-fixed"),
            ])
            .on_select(move |index, _, cx| {
                let mode = if index == 1 {
                    ColumnWidthMode::Fixed
                } else {
                    ColumnWidthMode::Adaptive
                };
                view_mode.update(cx, |this, cx| this.set_preset_width_mode(mode, cx));
            });

        let width_row = FieldRow::new(
            "library-preset-width-row",
            t(locale, "settings.columns.widthMode"),
            theme,
        )
        .control(width_tabs);

        div()
            .id("library-preset-basic-panel")
            .test_support()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_16)
            .child(
                SettingsCard::new("library-preset-basic-card", theme)
                    .flush_margin()
                    .field_row(name_row)
                    .field_row(width_row),
            )
            .into_any_element()
    }

    fn render_columns_tab(
        &self,
        preset: &ColumnPreset,
        locale: rv_core::Locale,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let visible_len = preset.columns.len();
        let mut order_list = SurfaceCard::subtle(theme)
            .id("library-preset-visible-order")
            .flex()
            .flex_col()
            .p(metrics::SPACE_8)
            .gap(metrics::SPACE_4);

        for (index, &col) in preset.columns.iter().enumerate() {
            let key = col.as_str();
            let col_text = column_label(locale, col).to_owned();
            let up_label = format!("{} {col_text}", t(locale, "library.presets.moveUp"));
            let down_label = format!("{} {col_text}", t(locale, "library.presets.moveDown"));
            let remove_label = format!("{} {col_text}", t(locale, "shell.close"));
            let view_up = cx.entity();
            let view_down = cx.entity();
            let view_remove = cx.entity();

            order_list = order_list.child(
                div()
                    .id(SharedString::from(format!(
                        "library-preset-order-row-{key}"
                    )))
                    .test_support()
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_8)
                    .px(metrics::SPACE_8)
                    .py(metrics::SPACE_4)
                    .rounded(metrics::RADIUS_SM)
                    .hover(|s| s.bg(theme.bg_hover))
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .items_center()
                            .gap(metrics::SPACE_8)
                            .min_w(px(0.))
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_3)
                                    .font_features(tabular_font_features())
                                    .child(format!("{:02}", index + 1)),
                            )
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .text_color(theme.fg)
                                    .child(observed_text(col_text)),
                            ),
                    )
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .items_center()
                            .gap(metrics::SPACE_4)
                            .child(
                                MonoButton::icon_only(
                                    SharedString::from(format!("library-preset-col-up-{key}")),
                                    IconName::ArrowUp,
                                    up_label.clone(),
                                )
                                .variant(MonoButtonVariant::Ghost)
                                .size(ControlSize::Compact)
                                .build(&theme, cx)
                                .disabled(index == 0)
                                .accessibility_label(up_label)
                                .on_click(move |_, _, cx| {
                                    view_up.update(cx, |this, cx| {
                                        this.move_preset_column(index, -1, cx);
                                    });
                                }),
                            )
                            .child(
                                MonoButton::icon_only(
                                    SharedString::from(format!("library-preset-col-down-{key}")),
                                    IconName::ArrowDown,
                                    down_label.clone(),
                                )
                                .variant(MonoButtonVariant::Ghost)
                                .size(ControlSize::Compact)
                                .build(&theme, cx)
                                .disabled(index + 1 >= visible_len)
                                .accessibility_label(down_label)
                                .on_click(move |_, _, cx| {
                                    view_down.update(cx, |this, cx| {
                                        this.move_preset_column(index, 1, cx);
                                    });
                                }),
                            )
                            .child(
                                MonoButton::icon_only(
                                    SharedString::from(format!("library-preset-col-hide-{key}")),
                                    IconName::Minus,
                                    remove_label.clone(),
                                )
                                .variant(MonoButtonVariant::Ghost)
                                .size(ControlSize::Compact)
                                .build(&theme, cx)
                                .disabled(visible_len <= 1)
                                .accessibility_label(remove_label)
                                .on_click(move |_, _, cx| {
                                    view_remove.update(cx, |this, cx| {
                                        this.toggle_preset_column(col, cx);
                                    });
                                }),
                            ),
                    ),
            );
        }

        let addable: Vec<ColumnId> = ALL_COLUMN_IDS
            .into_iter()
            .filter(|col| !preset.columns.contains(col))
            .collect();

        let mut panel = div()
            .id("library-preset-columns-panel")
            .test_support()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_16)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_8)
                    .child(FieldLabel::new(
                        t(locale, "library.presets.visibleOrder"),
                        theme,
                    ))
                    .child(order_list),
            );

        if !addable.is_empty() {
            let mut chips = div().flex_row_dir(cx).flex_wrap().gap(metrics::SPACE_6);
            for col in addable {
                let key = col.as_str();
                let label = column_label(locale, col).to_owned();
                let view_add = cx.entity();
                chips = chips.child(
                    MonoButton::new(
                        SharedString::from(format!("library-preset-add-col-{key}")),
                        label,
                    )
                    .variant(MonoButtonVariant::Secondary)
                    .size(ControlSize::Compact)
                    .icon(IconName::Plus)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        view_add.update(cx, |this, cx| this.toggle_preset_column(col, cx));
                    }),
                );
            }
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_8)
                    .child(FieldLabel::new(
                        t(locale, "library.presets.addableColumns"),
                        theme,
                    ))
                    .child(
                        SurfaceCard::subtle(theme)
                            .id("library-preset-available-columns")
                            .p(metrics::SPACE_12)
                            .child(chips),
                    ),
            );
        }

        panel.into_any_element()
    }
}

impl SettingsPageView for ColumnPresetsSettingsView {
    fn chrome(&mut self, _narrow: bool, cx: &mut Context<Self>) -> SettingsPageChrome {
        let Some(preset) = self.selected_preset() else {
            return SettingsPageChrome::default();
        };
        let entity = cx.entity();
        SettingsPageChrome {
            breadcrumb: Some(preset.name.clone()),
            on_exit_detail: Some(Box::new(move |_, cx| {
                entity.update(cx, |this, cx| this.exit_detail(cx));
            })),
            ..SettingsPageChrome::default()
        }
    }

    fn navigate(&mut self, item: Option<&str>, _window: &mut Window, cx: &mut Context<Self>) {
        match item.and_then(|raw| raw.parse::<i64>().ok()) {
            Some(preset_id) if self.presets.iter().any(|p| p.id == preset_id) => {
                self.enter_detail(preset_id, cx);
            }
            _ => self.exit_detail(cx),
        }
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        if self
            .filter_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(self.filter_input.clone());
        }
        self.name_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
            .then(|| self.name_input.clone())
    }

    fn cancel_confirmation(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.selected_preset_id.is_some() {
            self.exit_detail(cx);
            true
        } else {
            false
        }
    }
}

impl Render for ColumnPresetsSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locale = self.host.services().locale(cx);
        let theme = self.host.services().theme(cx);
        if let Some(preset) = self.selected_preset().cloned() {
            let needs_sync = self
                .synced_name_for
                .as_ref()
                .is_none_or(|(id, name)| *id != preset.id || name != &preset.name);
            if needs_sync {
                sync_input(&self.name_input, &preset.name, window, cx);
                self.synced_name_for = Some((preset.id, preset.name.clone()));
            }
            return div()
                .id("library-presets-settings-root")
                .test_support()
                .track_focus(&self.focus)
                .size_full()
                .bg(theme.bg)
                .child(self.render_detail(&preset, locale, theme, cx));
        }

        div()
            .id("library-presets-settings-root")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.bg)
            .child(self.render_master_list(locale, theme, cx))
    }
}
