#![forbid(unsafe_code)]
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::too_many_lines,
    reason = "standalone CLI component-library showcase and offscreen GPU snapshot harness"
)]
//! Standalone Metal/WGPU Component Library Showcase Gallery for `rv-components`.
//!
//! Usage:
//!   # Headless batch export of all 6 showcase boards across Light, Dark, and Arabic RTL:
//!   cargo run -p rv-components --example gallery --features test-support -- --snap-all /tmp/uikit-gallery
//!
//!   # Interactive desktop showcase window:
//!   cargo run -p rv-components --example gallery --features test-support -- [--board 1..6] [--theme light|dark] [--locale zh-Hans|en-US|ar]

use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::sync::Arc;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::time::Instant;

use gpui_kit::base::input::{InputState, TextareaState};
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _, RadioGroup, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, AppContext, Bounds, Context, Entity, FocusHandle, FontWeight, IntoElement, Keystroke,
    ParentElement, Point, Render, ScrollHandle, Styled, Window, WindowBounds, WindowOptions, div,
    px, rems, size,
};
use rv_components::{
    AlertBanner, AlertTone, BadgeSize, BadgeVariant, BrandMark, ChatComposerActionState,
    ChatComposerBar, ChatContextChip, ClampBehavior, CodeCard, CollapsibleCard, CollectionCard,
    CollectionToolbar, ColumnSort, ControlSize, CoverArt, CoverSize, Crumb, DataTable,
    DataTableColumn, DataTableRow, DetailPageScaffold, Disclosure, Divider, DividerLabelAlign,
    DividerTone, DropZone, EmptyDensity, EmptyState, EntityListRow, FieldGroup, FieldMessage,
    FieldRow, FieldSet, FieldStatus, FormField, FormFieldLayout, Icon, IconName, IconTile,
    IconTileSize, InlineCodeChip, InlineConfirm, KeyValueRow, KeyValueTable, KeyValueTableRow,
    LoadingRow, MetricStatCard, MetricStatRow, ModalFooter, ModalHeader, MonoBreadcrumb,
    MonoButton, MonoButtonLoadingPlacement, MonoButtonVariant, MonoCheckbox, MonoClipboard,
    MonoDropdownSelect, MonoInput, MonoKbd, MonoKbdGroup, MonoMenuRow, MonoNumberInput,
    MonoProgress, MonoProgressOrigin, MonoProgressSize, MonoSegmentedTab, MonoSegmentedTabs,
    MonoSkeleton, MonoSkeletonParagraph, MonoSkeletonRow, MonoSpinner, MonoSpinnerSize, MonoSwitch,
    MonoTagChip, MonoTextarea, MonoToggleChip, NavTab, NavTabs, OverflowMenuButton, PaneFooter,
    PaneHeader, PaneHeaderDensity, PathMode, PathPickerField, PathStatus, RadioListCard,
    RadioListOption, RevealActions, ScrollArea, SectionHeader, SelectOption, SelectableCard,
    SettingsCard, SliderState, SplitPane, SplitPaneState, StatusBadge, StatusDot, StatusDotSize,
    StepperControl, SurfaceCard, SurfaceVariant, TableDensity, ThemePreviewCard, ThumbAlignment,
    TrackSlider, TrackSliderTone, UnderlineTab, UnderlineTabs, VerticalFader, VerticalFaderBank,
    mono_menu_section_label, mono_menu_separator, mono_menu_surface, strip_tab_with_folder,
    tab_strip, tab_strip_bar,
};
use rv_core::{ColorThemeId, Locale, SupportedPlatform, ThemePreference, UiFontSize};
use rv_ui_kit::assets::ReelvoxAssets;
use rv_ui_kit::theme::{self, MonoTheme, ShellTheme, metrics};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Board {
    TokensSurfaces,
    ButtonsActions,
    InputsControls,
    NavMenusChrome,
    SettingsCollections,
    TablesBadgesChat,
    SkeletonPathsForms,
    PrecisionDawSplit,
    TablesOverlaysStates,
}

impl Board {
    const ALL: [Self; 9] = [
        Self::TokensSurfaces,
        Self::ButtonsActions,
        Self::InputsControls,
        Self::NavMenusChrome,
        Self::SettingsCollections,
        Self::TablesBadgesChat,
        Self::SkeletonPathsForms,
        Self::PrecisionDawSplit,
        Self::TablesOverlaysStates,
    ];

    fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or(Self::TokensSurfaces)
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|b| *b == self).unwrap_or(0)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn slug(self) -> &'static str {
        match self {
            Self::TokensSurfaces => "01-tokens-surfaces",
            Self::ButtonsActions => "02-buttons-actions",
            Self::InputsControls => "03-inputs-controls",
            Self::NavMenusChrome => "04-nav-menus-chrome",
            Self::SettingsCollections => "05-settings-collections",
            Self::TablesBadgesChat => "06-tables-badges-chat",
            Self::SkeletonPathsForms => "07-skeleton-paths-forms",
            Self::PrecisionDawSplit => "08-precision-daw-split",
            Self::TablesOverlaysStates => "09-tables-overlays-states",
        }
    }

    fn title(self, rtl: bool) -> &'static str {
        if rtl {
            return match self {
                Self::TokensSurfaces => "٠١ · الرموز والأسطح",
                Self::ButtonsActions => "٠٢ · الأزرار والإجراءات",
                Self::InputsControls => "٠٣ · المدخلات وعناصر التحكم",
                Self::NavMenusChrome => "٠٤ · التنقل والقوائم",
                Self::SettingsCollections => "٠٥ · الإعدادات والمجموعات",
                Self::TablesBadgesChat => "٠٦ · الجداول والشارات والمحادثة",
                Self::SkeletonPathsForms => "٠٧ · الهياكل والمسارات والنماذج",
                Self::PrecisionDawSplit => "٠٨ · الدقة الصوتية والتقسيم والتقدم",
                Self::TablesOverlaysStates => "٠٩ · الجداول المتقدمة وحالات التحميل",
            };
        }
        match self {
            Self::TokensSurfaces => "01 · Tokens, Themes & Surface Hierarchy",
            Self::ButtonsActions => "02 · Buttons, InlineConfirm, Clipboard & Actions",
            Self::InputsControls => "03 · Inputs, Dropdowns, Selection, Sliders & Faders",
            Self::NavMenusChrome => "04 · Navigation, Menus, Tabs & Pane Chrome",
            Self::SettingsCollections => {
                "05 · Settings Cards, Metrics, Collections & Detail Scaffold"
            }
            Self::TablesBadgesChat => "06 · Tables, Badges, Alerts, Composer & Modal Chrome",
            Self::SkeletonPathsForms => {
                "07 · MonoSkeleton, PathPickerField, NumberInput & FormField v2"
            }
            Self::PrecisionDawSplit => {
                "08 · Bipolar Sliders/Faders, Progress Origins, SplitPane & ScrollArea"
            }
            Self::TablesOverlaysStates => {
                "09 · Multi-Sort DataTable, Inline Edit KV, Loading Overlay & Badges v2"
            }
        }
    }

    fn tab_label(self) -> &'static str {
        match self {
            Self::TokensSurfaces => "01 Surfaces",
            Self::ButtonsActions => "02 Buttons",
            Self::InputsControls => "03 Inputs",
            Self::NavMenusChrome => "04 Nav/Menus",
            Self::SettingsCollections => "05 Settings",
            Self::TablesBadgesChat => "06 Tables/Chat",
            Self::SkeletonPathsForms => "07 Forms/Paths",
            Self::PrecisionDawSplit => "08 DAW/Split",
            Self::TablesOverlaysStates => "09 Data/States",
        }
    }

    fn size(self) -> (f32, f32) {
        match self {
            Self::TokensSurfaces => (1280.0, 880.0),
            Self::ButtonsActions => (1280.0, 840.0),
            Self::InputsControls => (1280.0, 920.0),
            Self::NavMenusChrome => (1280.0, 880.0),
            Self::SettingsCollections => (1280.0, 940.0),
            Self::TablesBadgesChat => (1280.0, 940.0),
            Self::SkeletonPathsForms => (1280.0, 900.0),
            Self::PrecisionDawSplit => (1280.0, 900.0),
            Self::TablesOverlaysStates => (1280.0, 920.0),
        }
    }
}

struct GalleryView {
    board: Board,
    color_theme: ColorThemeId,
    dark: bool,
    locale: Locale,
    interactive_chrome: bool,
    input_rest: Entity<InputState>,
    input_filled: Entity<InputState>,
    input_mask: Entity<InputState>,
    input_error: Entity<InputState>,
    input_disabled: Entity<InputState>,
    textarea_lrc: Entity<TextareaState>,
    textarea_chat_idle: Entity<TextareaState>,
    textarea_chat_active: Entity<TextareaState>,
    slider_playback: Entity<SliderState>,
    slider_volume: Entity<SliderState>,
    slider_locked: Entity<SliderState>,
    slider_bipolar_pan: Entity<SliderState>,
    slider_contain_vol: Entity<SliderState>,
    num_sample_rate: Entity<InputState>,
    num_buffer_ms: Entity<InputState>,
    num_gain_db: Entity<InputState>,
    kv_inline_input: Entity<InputState>,
    split_demo: Entity<SplitPaneState>,
    scroll_primary: ScrollHandle,
    scroll_secondary: ScrollHandle,
    detail_scroll: ScrollHandle,
    eq_bands: Vec<f32>,
    stepper_offset_ms: i32,
    switch_on: bool,
    switch_off: bool,
    checkbox_checked: bool,
    toggle_lossless: bool,
    toggle_cue: bool,
    selected_radio_card: usize,
    selected_radio_list: usize,
    selected_segment_3: usize,
    selected_segment_4: usize,
    selected_nav: usize,
    selected_underline: usize,
    selected_dropdown: String,
    disclosure_open: bool,
    collapsible_open: bool,
    focus_inline_idle: FocusHandle,
    focus_inline_armed: FocusHandle,
    focus_nav: Vec<FocusHandle>,
}

impl GalleryView {
    fn new(
        board: Board,
        color_theme: ColorThemeId,
        dark: bool,
        locale: Locale,
        interactive_chrome: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input_rest = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_placeholder("输入专辑、作曲家或 ISRC...", window, cx);
            s
        });
        let input_filled = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value("Goldberg Variations, BWV 988", window, cx);
            s
        });
        let input_mask = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value("sk-ant-api03-reelvox-master-94fA", window, cx);
            s.set_masked(true, window, cx);
            s
        });
        let input_error = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value("999999 Hz (超出采样率上限)", window, cx);
            s
        });
        let input_disabled = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value("/Volumes/Archive/Bach_1981.flac", window, cx);
            s
        });
        let textarea_lrc = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx);
            s.set_value(
                "[00:00.00] J.S. Bach - Goldberg Variations, BWV 988 (1981 Studio Recording)\n\
                 [00:12.40] Aria · Recorded at CBS 30th Street Studio, New York\n\
                 [01:58.15] Mastered in 96.0 kHz / 24-bit PCM · Dynamic Range DR14",
                window,
                cx,
            );
            s
        });
        let textarea_chat_idle = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx);
            s.set_placeholder("提问，或输入 / 调用命令与技能...", window, cx);
            s
        });
        let textarea_chat_active = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx);
            s.set_value("修正完成后再将专辑艺术家统一为 Glenn Gould", window, cx);
            s
        });
        let slider_playback =
            cx.new(|_| SliderState::new().min(0.0).max(100.0).default_value(62.0));
        let slider_volume = cx.new(|_| SliderState::new().min(0.0).max(100.0).default_value(78.0));
        let slider_locked = cx.new(|_| SliderState::new().min(0.0).max(100.0).default_value(100.0));
        let slider_bipolar_pan = cx.new(|_| {
            SliderState::new()
                .min(-100.0)
                .max(100.0)
                .step(1.0)
                .default_value(36.0)
        });
        let slider_contain_vol = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value(68.0)
        });
        let num_sample_rate = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value("96000", window, cx);
            s
        });
        let num_buffer_ms = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value("12.5", window, cx);
            s
        });
        let num_gain_db = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value("-3.5", window, cx);
            s
        });
        let kv_inline_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value("Glenn Gould (1981 Studio Remaster)", window, cx);
            s
        });
        let split_demo = cx.new(|_| {
            SplitPaneState::new(0.38)
                .min_primary(px(140.))
                .min_secondary(px(180.))
        });
        let focus_nav = (0..6).map(|_| cx.focus_handle()).collect();

        Self {
            board,
            color_theme,
            dark,
            locale,
            interactive_chrome,
            input_rest,
            input_filled,
            input_mask,
            input_error,
            input_disabled,
            textarea_lrc,
            textarea_chat_idle,
            textarea_chat_active,
            slider_playback,
            slider_volume,
            slider_locked,
            slider_bipolar_pan,
            slider_contain_vol,
            num_sample_rate,
            num_buffer_ms,
            num_gain_db,
            kv_inline_input,
            split_demo,
            scroll_primary: ScrollHandle::new(),
            scroll_secondary: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            eq_bands: vec![2.5, 1.5, 0.0, -1.5, -2.0, 0.5, 2.0, 3.0, 1.5, 0.0],
            stepper_offset_ms: 100,
            switch_on: true,
            switch_off: false,
            checkbox_checked: true,
            toggle_lossless: true,
            toggle_cue: false,
            selected_radio_card: 0,
            selected_radio_list: 1,
            selected_segment_3: 1,
            selected_segment_4: 0,
            selected_nav: 0,
            selected_underline: 1,
            selected_dropdown: "flac-l8".to_owned(),
            disclosure_open: true,
            collapsible_open: true,
            focus_inline_idle: cx.focus_handle(),
            focus_inline_armed: cx.focus_handle(),
            focus_nav,
        }
    }

    fn apply_theme(&self, cx: &mut App) {
        let pref = if self.dark {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        theme::apply_theme_to_gpui(
            self.color_theme,
            pref,
            self.locale,
            self.dark,
            UiFontSize::Default,
            cx,
        );
    }

    fn render_board_header(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let rtl = LayoutDirection::global(cx).is_rtl();
        let weak = cx.entity().downgrade();
        div()
            .w_full()
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_12)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_10)
                    .child(BrandMark::new(px(30.), *theme))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_2)
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_LG)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child(self.board.title(rtl)),
                            )
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_3)
                                    .child(format!(
                                        "rv-ui-kit · {} · {} · {}",
                                        self.color_theme.as_str(),
                                        if self.dark { "Dark" } else { "Light" },
                                        self.locale.code()
                                    )),
                            ),
                    ),
            )
            .when(self.interactive_chrome, |row| {
                let weak_board = weak.clone();
                row.child(
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_8)
                        .child(
                            MonoSegmentedTabs::new("gallery-board-tabs", *theme)
                                .size(ControlSize::Compact)
                                .selected_index(self.board.index())
                                .tabs(Board::ALL.iter().enumerate().map(|(i, b)| {
                                    MonoSegmentedTab::new(b.tab_label())
                                        .id(format!("board-tab-{i}"))
                                }))
                                .on_select(move |idx, _, cx| {
                                    let _ = weak_board.update(cx, |this, cx| {
                                        this.board = Board::from_index(idx);
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            MonoButton::new(
                                "gallery-toggle-dark",
                                if self.dark { "Light" } else { "Dark" },
                            )
                            .variant(MonoButtonVariant::Secondary)
                            .size(ControlSize::Compact)
                            .build(theme, cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dark = !this.dark;
                                this.apply_theme(cx);
                                cx.notify();
                            })),
                        )
                        .child(
                            MonoButton::new(
                                "gallery-toggle-rtl",
                                if self.locale == Locale::Ar {
                                    "LTR"
                                } else {
                                    "RTL"
                                },
                            )
                            .variant(MonoButtonVariant::Secondary)
                            .size(ControlSize::Compact)
                            .build(theme, cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.locale = if this.locale == Locale::Ar {
                                    Locale::ZhHans
                                } else {
                                    Locale::Ar
                                };
                                this.apply_theme(cx);
                                cx.notify();
                            })),
                        ),
                )
            })
            .when(!self.interactive_chrome, |row| {
                row.child(
                    StatusBadge::new(
                        "gallery-spec-pill",
                        "PURE GPUI · RV-UI-KIT",
                        BadgeVariant::Neutral,
                        *theme,
                    )
                    .mono(true),
                )
            })
    }

    fn section_box(
        &self,
        id: &'static str,
        title: &'static str,
        theme: &MonoTheme,
        content: impl IntoElement,
    ) -> impl IntoElement {
        SurfaceCard::stage(*theme)
            .id(id)
            .p(metrics::SPACE_16)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(SectionHeader::new(format!("{id}-hdr"), title, *theme))
            .child(content)
    }

    fn render_board_1(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let surfaces = [
            (
                "surf-stage",
                SurfaceVariant::Stage,
                "SurfaceCard::stage",
                "画布主模块 · R12",
            ),
            (
                "surf-recessed",
                SurfaceVariant::Recessed,
                "SurfaceCard::recessed",
                "下沉属性井 · R10",
            ),
            (
                "surf-subtle",
                SurfaceVariant::Subtle,
                "SurfaceCard::subtle",
                "轻量分组卡 · R10",
            ),
            (
                "surf-elevated",
                SurfaceVariant::Elevated,
                "SurfaceCard::elevated",
                "悬浮卡片 · R12",
            ),
            (
                "surf-composer",
                SurfaceVariant::Composer,
                "SurfaceCard::composer",
                "AI 提问输入舱 · R14",
            ),
            (
                "surf-code",
                SurfaceVariant::Code,
                "SurfaceCard::code",
                "代码块容器 · R8",
            ),
            (
                "surf-pill",
                SurfaceVariant::FloatingPill,
                "SurfaceCard::floating_pill",
                "胶囊工具条 · Full",
            ),
            (
                "surf-ghost",
                SurfaceVariant::DragGhost,
                "SurfaceCard::drag_ghost",
                "1.5px 朱砂拖拽浮层 · R12",
            ),
        ];

        let themes_grid = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_10)
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_10)
                    .child(
                        div().flex_1().child(
                            ThemePreviewCard::new(
                                "theme-archival",
                                "典藏暖石 · Archival Stone",
                                ColorThemeId::ArchivalStone,
                                *theme,
                            )
                            .checked(true)
                            .default_badge("theme-archival-def", "默认")
                            .set_position(1, 4),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            ThemePreviewCard::new(
                                "theme-silver",
                                "银盐暗房 · Silver Gelatin",
                                ColorThemeId::SilverGelatin,
                                *theme,
                            )
                            .set_position(2, 4),
                        ),
                    ),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_10)
                    .child(
                        div().flex_1().child(
                            ThemePreviewCard::new(
                                "theme-walnut",
                                "胡桃黄铜 · Walnut Brass",
                                ColorThemeId::WalnutBrass,
                                *theme,
                            )
                            .set_position(3, 4),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            ThemePreviewCard::new(
                                "theme-prussian",
                                "普鲁士钛 · Prussian Titanium",
                                ColorThemeId::PrussianTitanium,
                                *theme,
                            )
                            .set_position(4, 4),
                        ),
                    ),
            );

        let brand_cover_row = div()
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_12)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(BrandMark::new(px(22.), *theme))
                    .child(BrandMark::new(px(30.), *theme))
                    .child(BrandMark::new(px(40.), *theme))
                    .child(div().h(px(28.)).child(Divider::vertical(*theme)))
                    .child(CoverArt::new(1, None, CoverSize::custom_px(32.), *theme))
                    .child(CoverArt::new(2, None, CoverSize::custom_px(56.), *theme)),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(IconTile::new(IconName::Folder, *theme).size(IconTileSize::Sm))
                    .child(
                        IconTile::new(IconName::SlidersHorizontal, *theme)
                            .size(IconTileSize::Md)
                            .accent(true),
                    )
                    .child(IconTile::new(IconName::Cpu, *theme).size(IconTileSize::Lg))
                    .child(div().h(px(28.)).child(Divider::vertical(*theme)))
                    .child(StatusDot::new("dot-ok", theme.ok).size(StatusDotSize::Md))
                    .child(StatusDot::new("dot-warn", theme.warn).size(StatusDotSize::Md))
                    .child(StatusDot::new("dot-err", theme.err).size(StatusDotSize::Md))
                    .child(StatusDot::new("dot-accent", theme.accent).size(StatusDotSize::Sm))
                    .child(StatusDot::new("dot-muted", theme.fg_3).size(StatusDotSize::Sm)),
            );

        let surface_rows = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_10)
            .child(div().flex_row_dir(cx).gap(metrics::SPACE_10).children(
                surfaces[0..4].iter().map(|(id, variant, name, desc)| {
                    SurfaceCard::new(*variant, *theme)
                        .id(*id)
                        .flex_1()
                        .p(metrics::SPACE_12)
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_4)
                        .child(
                            div()
                                .font_family(theme::mono_font_family(cx))
                                .text_size(metrics::FONT_SIZE_XS)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg)
                                .child(*name),
                        )
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_XS)
                                .text_color(theme.fg_3)
                                .child(*desc),
                        )
                }),
            ))
            .child(div().flex_row_dir(cx).gap(metrics::SPACE_10).children(
                surfaces[4..8].iter().map(|(id, variant, name, desc)| {
                    SurfaceCard::new(*variant, *theme)
                        .id(*id)
                        .flex_1()
                        .p(metrics::SPACE_12)
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_4)
                        .child(
                            div()
                                .font_family(theme::mono_font_family(cx))
                                .text_size(metrics::FONT_SIZE_XS)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if *variant == SurfaceVariant::DragGhost {
                                    theme.accent
                                } else {
                                    theme.fg
                                })
                                .child(*name),
                        )
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_XS)
                                .text_color(theme.fg_3)
                                .child(*desc),
                        )
                }),
            ));

        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_14)
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_14)
                    .child(div().flex_1().child(self.section_box(
                        "b1-themes",
                        "FOUR ARCHIVAL THEMES (THEMEPREVIEWCARD)",
                        theme,
                        themes_grid,
                    )))
                    .child(div().w(px(470.)).child(self.section_box(
                        "b1-brand",
                        "BRANDMARK · COVERART · ICONTILE · STATUSDOT · CODECARD",
                        theme,
                        div()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_12)
                            .child(brand_cover_row)
                            .child(Divider::horizontal(*theme).tone(DividerTone::Subtle))
                            .child(
                                CodeCard::new(
                                    "b1-codecard",
                                    "sh",
                                    "ffprobe -v error -show_streams Bach_BWV988.flac",
                                    *theme,
                                )
                                .copy_label("复制")
                                .body(
                                    div()
                                        .font_family(theme::mono_font_family(cx))
                                        .text_size(metrics::FONT_SIZE_XS)
                                        .text_color(theme.fg_2)
                                        .child(
                                            "ffprobe -v error -show_streams Bach_BWV988.flac\n\
                                             codec=flac  rate=96000  bits=24  DR14",
                                        ),
                                ),
                            ),
                    ))),
            )
            .child(self.section_box(
                "b1-surfaces",
                "EIGHT SEMANTIC SURFACECARD VARIANTS",
                theme,
                surface_rows,
            ))
    }

    fn render_board_2(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let variants = [
            ("Primary", MonoButtonVariant::Primary, "保存修改"),
            ("Secondary", MonoButtonVariant::Secondary, "批量规则"),
            ("Subtle", MonoButtonVariant::Subtle, "频谱对比"),
            ("Ghost", MonoButtonVariant::Ghost, "重置默认"),
            ("Field", MonoButtonVariant::Field, "FLAC 无损"),
            ("Danger", MonoButtonVariant::Danger, "永久删除"),
            ("DangerSoft", MonoButtonVariant::DangerSoft, "移除分轨"),
            ("DangerGhost", MonoButtonVariant::DangerGhost, "清空历史"),
        ];

        let matrix = div().flex().flex_col().gap(metrics::SPACE_8).children(
            variants
                .iter()
                .enumerate()
                .map(|(row_i, (name, variant, label))| {
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_12)
                        .child(
                            div()
                                .w(px(108.))
                                .text_size(metrics::FONT_SIZE_XS)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.fg_2)
                                .child(*name),
                        )
                        .child(
                            MonoButton::new(format!("btn-xs-{row_i}"), *label)
                                .variant(*variant)
                                .size(ControlSize::Compact)
                                .build(theme, cx),
                        )
                        .child(
                            MonoButton::new(format!("btn-sm-{row_i}"), *label)
                                .variant(*variant)
                                .size(ControlSize::Default)
                                .build(theme, cx),
                        )
                        .child(
                            MonoButton::new(format!("btn-md-{row_i}"), *label)
                                .variant(*variant)
                                .size(ControlSize::Large)
                                .build(theme, cx),
                        )
                        .child(
                            MonoButton::new(format!("btn-dis-{row_i}"), *label)
                                .variant(*variant)
                                .size(ControlSize::Default)
                                .build(theme, cx)
                                .disabled(true),
                        )
                }),
        );

        let icons_and_kbd = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_14)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        MonoButton::new("btn-with-icon", "添加曲库目录")
                            .variant(MonoButtonVariant::Secondary)
                            .icon(IconName::FolderPlus)
                            .build(theme, cx),
                    )
                    .child(
                        MonoButton::icon_only("btn-ico-settings", IconName::Settings, "设置")
                            .variant(MonoButtonVariant::Secondary)
                            .build(theme, cx),
                    )
                    .child(
                        MonoButton::icon_only("btn-ico-play", IconName::Play, "播放")
                            .variant(MonoButtonVariant::Primary)
                            .build(theme, cx),
                    )
                    .child(
                        MonoButton::icon_only("btn-ico-repeat", IconName::Repeat, "循环")
                            .variant(MonoButtonVariant::Subtle)
                            .build(theme, cx),
                    )
                    .child(OverflowMenuButton::new(
                        "btn-ico-more",
                        "更多选项",
                        *theme,
                        |menu, _, _| menu,
                    ))
                    .child(
                        MonoButton::icon_only("btn-ico-close", IconName::X, "关闭")
                            .variant(MonoButtonVariant::Ghost)
                            .build(theme, cx),
                    ),
            )
            .child(Divider::horizontal(*theme))
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_3)
                            .child("MonoKbd:"),
                    )
                    .child(
                        MonoKbd::new(Keystroke::parse("cmd-k").unwrap_or_default(), *theme)
                            .platform(SupportedPlatform::Darwin),
                    )
                    .child(
                        MonoKbd::new(Keystroke::parse("cmd-shift-p").unwrap_or_default(), *theme)
                            .platform(SupportedPlatform::Darwin),
                    )
                    .child(
                        MonoKbd::new(Keystroke::parse("ctrl-shift-i").unwrap_or_default(), *theme)
                            .platform(SupportedPlatform::Linux),
                    )
                    .child(MonoKbd::from_label("ESC", *theme)),
            )
            .child(Divider::horizontal(*theme))
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_10)
                    .child(
                        MonoClipboard::new("b2-clip-labeled", *theme)
                            .size(ControlSize::Default)
                            .label("复制配置")
                            .value("reelvox-config"),
                    )
                    .child(
                        MonoClipboard::new("b2-clip-icon", *theme)
                            .size(ControlSize::Default)
                            .tooltip("复制路径")
                            .value("/Volumes/MasterArchive"),
                    ),
            );

        let bottom_row = div()
            .flex_row_dir(cx)
            .gap(metrics::SPACE_14)
            .child(
                div().flex_1().child(
                    self.section_box(
                        "b2-inline-confirm",
                        "INLINECONFIRM (IDLE & ARMED)",
                        theme,
                        div()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_10)
                            .child(
                                SurfaceCard::subtle(*theme)
                                    .id("b2-ic-idle-box")
                                    .p(metrics::SPACE_10)
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(metrics::FONT_SIZE_XS)
                                            .text_color(theme.fg_3)
                                            .child("常态 (Idle):"),
                                    )
                                    .child(
                                        InlineConfirm::new(
                                            "ic-idle",
                                            "确认移除此供应商?",
                                            &self.focus_inline_idle,
                                            *theme,
                                        )
                                        .trigger("移除此供应商", None)
                                        .confirm_button("ic-idle-ok", "确认移除", None)
                                        .cancel_button("ic-idle-cancel", "取消")
                                        .armed(false),
                                    ),
                            )
                            .child(
                                SurfaceCard::subtle(*theme)
                                    .id("b2-ic-armed-box")
                                    .p(metrics::SPACE_10)
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(metrics::FONT_SIZE_XS)
                                            .text_color(theme.fg_3)
                                            .child("布防 (Armed):"),
                                    )
                                    .child(
                                        InlineConfirm::new(
                                            "ic-armed",
                                            "确认移除?",
                                            &self.focus_inline_armed,
                                            *theme,
                                        )
                                        .trigger("移除此供应商", None)
                                        .confirm_button("ic-armed-ok", "确认移除", None)
                                        .cancel_button("ic-armed-cancel", "取消")
                                        .armed(true),
                                    ),
                            ),
                    ),
                ),
            )
            .child(
                div().flex_1().child(
                    self.section_box(
                        "b2-reveal",
                        "REVEALACTIONS (HOVER / FOCUS REVEAL ROW)",
                        theme,
                        SurfaceCard::subtle(*theme)
                            .id("b2-reveal-row")
                            .px(metrics::SPACE_12)
                            .py(metrics::SPACE_8)
                            .flex_row_dir(cx)
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .text_color(theme.fg)
                                    .child("01  Aria · Glenn Gould (1981 Studio Recording)"),
                            )
                            .child(
                                RevealActions::new("b2-reveal-actions", true)
                                    .child(
                                        MonoButton::new("rev-play", "试听")
                                            .variant(MonoButtonVariant::Secondary)
                                            .size(ControlSize::Compact)
                                            .icon(IconName::Play)
                                            .build(theme, cx),
                                    )
                                    .child(
                                        MonoButton::new("rev-edit", "属性")
                                            .variant(MonoButtonVariant::Secondary)
                                            .size(ControlSize::Compact)
                                            .icon(IconName::Pencil)
                                            .build(theme, cx),
                                    )
                                    .child(OverflowMenuButton::new(
                                        "rev-more",
                                        "更多",
                                        *theme,
                                        |m, _, _| m,
                                    )),
                            ),
                    ),
                ),
            );

        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_14)
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_14)
                    .child(div().flex_1().child(self.section_box(
                        "b2-matrix",
                        "MONOBUTTON 8 VARIANTS × XS (24) / SM (28) / MD (32) / DISABLED",
                        theme,
                        matrix,
                    )))
                    .child(div().w(px(460.)).child(self.section_box(
                        "b2-icons",
                        "ICON BUTTONS · OVERFLOW · MONOKBD · MONOCLIPBOARD",
                        theme,
                        icons_and_kbd,
                    ))),
            )
            .child(bottom_row)
    }

    fn render_board_3(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let cur_dd = self.selected_dropdown.as_str();
        let dropdown_options = vec![
            SelectOption::new(
                "opt-flac",
                "FLAC 无损压缩 (Level 8)",
                "flac-l8".to_owned(),
                cur_dd == "flac-l8",
            )
            .badge("opt-flac-b", "无损", BadgeVariant::Ok, true),
            SelectOption::new(
                "opt-alac",
                "ALAC Apple 无损 (.m4a)",
                "alac".to_owned(),
                cur_dd == "alac",
            )
            .badge("opt-alac-b", "macOS", BadgeVariant::Neutral, false),
            SelectOption::new(
                "opt-wav",
                "WAV 未压缩线性 PCM",
                "wav".to_owned(),
                cur_dd == "wav",
            ),
            SelectOption::new(
                "opt-opus",
                "Opus 160 kbps 透明档",
                "opus".to_owned(),
                cur_dd == "opus",
            )
            .disabled(true),
        ];
        let dd_label = match cur_dd {
            "alac" => "ALAC Apple 无损 (.m4a)",
            "wav" => "WAV 未压缩线性 PCM",
            _ => "FLAC 无损压缩 (Level 8)",
        };
        let weak_dd = weak.clone();

        let inputs_col = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_10)
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_10)
                    .child(
                        div().flex_1().child(
                            FormField::new("静息态 (Md 28px)", *theme)
                                .id("b3-ff-1")
                                .control(
                                    MonoInput::new(&self.input_rest, *theme)
                                        .size(ControlSize::Default)
                                        .prefix(
                                            Icon::new(IconName::Search)
                                                .xsmall()
                                                .text_color(theme.fg_3),
                                        ),
                                ),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            FormField::new("已填写 + 清空槽 (Lg 32px)", *theme)
                                .id("b3-ff-2")
                                .required(true)
                                .control(
                                    MonoInput::new(&self.input_filled, *theme)
                                        .size(ControlSize::Large)
                                        .cleanable(true),
                                ),
                        ),
                    ),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_10)
                    .child(
                        div().flex_1().child(
                            FormField::new("密钥掩码 (Mask Toggle)", *theme)
                                .id("b3-ff-3")
                                .control(
                                    MonoInput::new(&self.input_mask, *theme)
                                        .size(ControlSize::Default)
                                        .mask_toggle(),
                                ),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            FormField::new("校验错误态 (Error)", *theme)
                                .id("b3-ff-4")
                                .error("采样率不得超过 768 kHz")
                                .control(
                                    MonoInput::new(&self.input_error, *theme)
                                        .size(ControlSize::Default)
                                        .error(true),
                                ),
                        ),
                    ),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_10)
                    .child(
                        div().flex_1().child(
                            FormField::new("禁用只读态 (Sm 24px)", *theme)
                                .id("b3-ff-5")
                                .control(
                                    MonoInput::new(&self.input_disabled, *theme)
                                        .size(ControlSize::Compact)
                                        .disabled(true),
                                ),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            FormField::new("MonoDropdownSelect (固定宽度)", *theme)
                                .id("b3-ff-6")
                                .control(
                                    MonoDropdownSelect::new(
                                        "b3-dropdown",
                                        dd_label,
                                        dropdown_options,
                                        *theme,
                                    )
                                    .trigger_width(px(240.))
                                    .on_select(
                                        move |val, _, cx| {
                                            let _ = weak_dd.update(cx, |this, cx| {
                                                this.selected_dropdown = val;
                                                cx.notify();
                                            });
                                        },
                                    ),
                                ),
                        ),
                    ),
            )
            .child(MonoTextarea::new(&self.textarea_lrc, *theme).h(px(76.)))
            .child(
                SurfaceCard::subtle(*theme).id("b3-stepper-card").child(
                    FieldRow::new("b3-stepper-row", "默认歌词时间轴偏移 (ms)", *theme)
                        .in_card()
                        .divider(false)
                        .control(
                            StepperControl::new(
                                "b3-stepper",
                                format!("{:+} ms", self.stepper_offset_ms),
                                *theme,
                            )
                            .on_decrement(cx.listener(|this, _, _, cx| {
                                this.stepper_offset_ms -= 50;
                                cx.notify();
                            }))
                            .on_increment(cx.listener(
                                |this, _, _, cx| {
                                    this.stepper_offset_ms += 50;
                                    cx.notify();
                                },
                            )),
                        ),
                ),
            );

        let weak_tc1 = weak.clone();
        let weak_tc2 = weak.clone();
        let selection_col = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_16)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_8)
                            .child(
                                MonoCheckbox::new("chk-unchecked")
                                    .theme(*theme)
                                    .checked(false)
                                    .child("未选 (Unchecked)"),
                            )
                            .child(
                                MonoCheckbox::new("chk-checked")
                                    .theme(*theme)
                                    .checked(self.checkbox_checked)
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        this.checkbox_checked = *checked;
                                        cx.notify();
                                    }))
                                    .child("选中 (Checked)"),
                            )
                            .child(
                                MonoCheckbox::new("chk-indet")
                                    .theme(*theme)
                                    .indeterminate(true)
                                    .child("半选 (Indeterminate)"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_10)
                            .child(
                                MonoSwitch::new("sw-on", *theme)
                                    .label("开启 (On)")
                                    .checked(self.switch_on)
                                    .on_change(cx.listener(|this, v: &bool, _, cx| {
                                        this.switch_on = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                MonoSwitch::new("sw-off", *theme)
                                    .label("关闭 (Off)")
                                    .checked(self.switch_off)
                                    .on_change(cx.listener(|this, v: &bool, _, cx| {
                                        this.switch_off = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                MonoSwitch::new("sw-dis", *theme)
                                    .label("禁用 (Disabled)")
                                    .checked(true)
                                    .disabled(true),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_8)
                    .child(
                        MonoToggleChip::new("chip-lossless", "仅显示真无损")
                            .theme(*theme)
                            .icon(IconName::Check)
                            .selected(self.toggle_lossless)
                            .on_press(move |_, cx| {
                                let _ = weak_tc1.update(cx, |this, cx| {
                                    this.toggle_lossless = !this.toggle_lossless;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        MonoToggleChip::new("chip-cue", "含 CUE 分轨")
                            .theme(*theme)
                            .selected(self.toggle_cue)
                            .on_press(move |_, cx| {
                                let _ = weak_tc2.update(cx, |this, cx| {
                                    this.toggle_cue = !this.toggle_cue;
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .child(
                RadioGroup::new("b3-radio-cards")
                    .aria_label("编码档位")
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_8)
                    .child(
                        SelectableCard::new("sc-0", *theme)
                            .radio_indicator(true)
                            .checked(self.selected_radio_card == 0)
                            .set_position(1, 2)
                            .on_change(cx.listener(|this, _, _, cx| {
                                this.selected_radio_card = 0;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child("FLAC · Level 8 (选中)"),
                            ),
                    )
                    .child(
                        SelectableCard::new("sc-1", *theme)
                            .radio_indicator(true)
                            .checked(self.selected_radio_card == 1)
                            .set_position(2, 2)
                            .on_change(cx.listener(|this, _, _, cx| {
                                this.selected_radio_card = 1;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .text_color(theme.fg_2)
                                    .child("Opus · 160 kbps (未选)"),
                            ),
                    ),
            );

        let eq_faders: Vec<VerticalFader> = [
            "31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k",
        ]
        .into_iter()
        .enumerate()
        .map(|(idx, band)| {
            let val = self.eq_bands[idx];
            let weak_eq = weak.clone();
            VerticalFader::new(format!("eq-band-{idx}"), band, val, -12.0, 12.0, *theme)
                .track_height(px(108.))
                .value_label(format!("{val:+.1}"))
                .on_change(move |next, _, cx| {
                    let _ = weak_eq.update(cx, |this, cx| {
                        this.eq_bands[idx] = next;
                        cx.notify();
                    });
                })
        })
        .collect();

        let sliders_and_faders = div()
            .flex_row_dir(cx)
            .gap(metrics::SPACE_16)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_10)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_4)
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_2)
                                    .child("TrackSlider · Playback (朱砂进度条 · 62%)"),
                            )
                            .child(
                                TrackSlider::new(
                                    "sl-play",
                                    &self.slider_playback,
                                    "播放进度",
                                    *theme,
                                )
                                .tone(TrackSliderTone::Playback),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_4)
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_2)
                                    .child("TrackSlider · Volume (石墨音量 · 78%) & Locked 0 dBFS"),
                            )
                            .child(
                                div()
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .gap(metrics::SPACE_12)
                                    .child(
                                        div().flex_1().child(
                                            TrackSlider::new(
                                                "sl-vol",
                                                &self.slider_volume,
                                                "音量",
                                                *theme,
                                            )
                                            .tone(TrackSliderTone::Volume),
                                        ),
                                    )
                                    .child(
                                        div().w(px(140.)).child(
                                            TrackSlider::new(
                                                "sl-lock",
                                                &self.slider_locked,
                                                "0 dBFS 锁定",
                                                *theme,
                                            )
                                            .tone(TrackSliderTone::Volume)
                                            .locked_zero_dbfs(true),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_6)
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_2)
                                    .child("MonoProgress (75%) & MonoSpinner (14 / 18 / 24px)"),
                            )
                            .child(
                                MonoProgress::new("b3-prog-ok", *theme)
                                    .value(75.0)
                                    .size(MonoProgressSize::Sm)
                                    .color(theme.ok),
                            )
                            .child(
                                div()
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .gap(metrics::SPACE_12)
                                    .child(
                                        MonoSpinner::new("sp-sm")
                                            .size(MonoSpinnerSize::Sm)
                                            .color(theme.accent),
                                    )
                                    .child(
                                        MonoSpinner::new("sp-md")
                                            .size(MonoSpinnerSize::Md)
                                            .color(theme.accent),
                                    )
                                    .child(
                                        MonoSpinner::new("sp-lg")
                                            .size(MonoSpinnerSize::Lg)
                                            .color(theme.fg_2),
                                    ),
                            ),
                    ),
            )
            .child(div().w(px(520.)).child(VerticalFaderBank::new(
                "b3-eq-bank",
                eq_faders,
                *theme,
            )));

        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_14)
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_14)
                    .child(div().flex_1().child(self.section_box(
                        "b3-inputs",
                        "MONOINPUT · FORMFIELD · MONODROPDOWNSELECT · MONOTEXTAREA · STEPPER",
                        theme,
                        inputs_col,
                    )))
                    .child(div().w(px(450.)).child(self.section_box(
                        "b3-selection",
                        "MONOCHECKBOX · MONOSWITCH · TOGGLECHIP · SELECTABLECARD",
                        theme,
                        selection_col,
                    ))),
            )
            .child(self.section_box(
                "b3-sliders",
                "TRACKSLIDER · MONOPROGRESS · MONOSPINNER · 10-BAND VERTICALFADERBANK",
                theme,
                sliders_and_faders,
            ))
    }

    fn render_board_4(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let rtl = LayoutDirection::global(cx).is_rtl();
        let weak = cx.entity().downgrade();
        let weak_nav = weak.clone();
        let weak_ul = weak.clone();
        let weak_s3 = weak.clone();
        let weak_s4 = weak.clone();

        let nav_sidebar = SurfaceCard::recessed(*theme)
            .id("b4-nav-box")
            .w(px(230.))
            .p(metrics::SPACE_8)
            .child(
                NavTabs::new("b4-nav-tabs", "设置导航", *theme)
                    .selected_index(self.selected_nav)
                    .on_select(move |idx, _, cx| {
                        let _ = weak_nav.update(cx, |this, cx| {
                            this.selected_nav = idx;
                            cx.notify();
                        });
                    })
                    .group(if rtl {
                        "إعدادات النظام"
                    } else {
                        "系统设置"
                    })
                    .tab(
                        NavTab::new(
                            "nav-app",
                            if rtl {
                                "المظهر واللغة"
                            } else {
                                "外观与语言"
                            },
                            &self.focus_nav[0],
                        )
                        .icon(IconName::Palette),
                    )
                    .tab(
                        NavTab::new(
                            "nav-out",
                            if rtl {
                                "الإخراج والأجهزة"
                            } else {
                                "输出与设备"
                            },
                            &self.focus_nav[1],
                        )
                        .icon(IconName::Speaker),
                    )
                    .tab(
                        NavTab::new(
                            "nav-proxy",
                            if rtl { "الوكيل" } else { "代理" },
                            &self.focus_nav[2],
                        )
                        .icon(IconName::Globe),
                    )
                    .group(if rtl {
                        "الذكاء الاصطناعي"
                    } else {
                        "AI"
                    })
                    .tab(
                        NavTab::new(
                            "nav-prov",
                            if rtl {
                                "مزودو النماذج"
                            } else {
                                "模型供应商"
                            },
                            &self.focus_nav[3],
                        )
                        .icon(IconName::Sparkles),
                    )
                    .tab(
                        NavTab::new(
                            "nav-skills",
                            if rtl {
                                "المهارات"
                            } else {
                                "技能管理"
                            },
                            &self.focus_nav[4],
                        )
                        .icon(IconName::Terminal),
                    )
                    .tab(
                        NavTab::new(
                            "nav-mcp",
                            if rtl { "خدمات MCP" } else { "MCP 服务" },
                            &self.focus_nav[5],
                        )
                        .icon(IconName::Plug),
                    ),
            );

        let nav_right = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                SurfaceCard::subtle(*theme)
                    .id("b4-crumb-box")
                    .px(metrics::SPACE_12)
                    .py(metrics::SPACE_8)
                    .child(
                        MonoBreadcrumb::new("b4-crumb", "设置面包屑", *theme).crumbs([
                            Crumb::new(
                                "c1",
                                if rtl {
                                    "الإعدادات"
                                } else {
                                    "偏好设置"
                                },
                            )
                            .on_click(|_, _| {}),
                            Crumb::new("c2", "AI").on_click(|_, _| {}),
                            Crumb::new(
                                "c3",
                                if rtl {
                                    "المزودون"
                                } else {
                                    "模型供应商"
                                },
                            )
                            .on_click(|_, _| {}),
                            Crumb::new("c4", "Anthropic Official"),
                        ]),
                    ),
            )
            .child(
                UnderlineTabs::new("b4-underline", *theme)
                    .selected_index(self.selected_underline)
                    .tab(UnderlineTab::new(
                        "ut-0",
                        if rtl {
                            "نظرة عامة"
                        } else {
                            "连接与凭据"
                        },
                    ))
                    .tab(UnderlineTab::new(
                        "ut-1",
                        if rtl {
                            "النماذج"
                        } else {
                            "模型列表 (12)"
                        },
                    ))
                    .tab(UnderlineTab::new(
                        "ut-2",
                        if rtl {
                            "الأذونات"
                        } else {
                            "工具权限"
                        },
                    ))
                    .on_select(move |idx, _, cx| {
                        let _ = weak_ul.update(cx, |this, cx| {
                            this.selected_underline = idx;
                            cx.notify();
                        });
                    }),
            )
            .child(
                SurfaceCard::subtle(*theme)
                    .id("b4-seg-box")
                    .p(metrics::SPACE_10)
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_8)
                    .child(
                        MonoSegmentedTabs::new("b4-seg-3", *theme)
                            .selected_index(self.selected_segment_3)
                            .tabs([
                                MonoSegmentedTab::new(if rtl {
                                    "مباشر"
                                } else {
                                    "不使用代理"
                                })
                                .id("s3-0"),
                                MonoSegmentedTab::new(if rtl {
                                    "النظام"
                                } else {
                                    "系统默认"
                                })
                                .id("s3-1"),
                                MonoSegmentedTab::new(if rtl {
                                    "مخصص"
                                } else {
                                    "自定义代理"
                                })
                                .id("s3-2"),
                            ])
                            .on_select(move |idx, _, cx| {
                                let _ = weak_s3.update(cx, |this, cx| {
                                    this.selected_segment_3 = idx;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        MonoSegmentedTabs::new("b4-seg-4", *theme)
                            .selected_index(self.selected_segment_4)
                            .tabs([
                                MonoSegmentedTab::new("常用元数据").id("s4-0"),
                                MonoSegmentedTab::new("内嵌封面").id("s4-1"),
                                MonoSegmentedTab::new("批量规则").id("s4-2"),
                                MonoSegmentedTab::new("原始帧 (Raw)").id("s4-3"),
                            ])
                            .on_select(move |idx, _, cx| {
                                let _ = weak_s4.update(cx, |this, cx| {
                                    this.selected_segment_4 = idx;
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .child(
                tab_strip_bar("b4-tab-strip-bar", theme, cx)
                    .px(metrics::SPACE_8)
                    .rounded(metrics::RADIUS_MD)
                    .child(
                        tab_strip("b4-tab-strip", Some("工作列表标签".into()))
                            .flex_row_dir(cx)
                            .items_center()
                            .gap(metrics::SPACE_4)
                            .child(
                                strip_tab_with_folder(
                                    "st-watched",
                                    if rtl {
                                        "مجلد مراقب · باخ"
                                    } else {
                                        "巴赫母带监听目录"
                                    },
                                    true,
                                    true,
                                    None,
                                    theme,
                                    cx,
                                )
                                .px(metrics::SPACE_8)
                                .child(if rtl {
                                    "مجلد مراقب · باخ"
                                } else {
                                    "巴赫母带监听目录"
                                }),
                            )
                            .child(
                                strip_tab_with_folder(
                                    "st-custom",
                                    if rtl {
                                        "قائمة مخصصة"
                                    } else {
                                        "爵士黑胶转录"
                                    },
                                    false,
                                    false,
                                    None,
                                    theme,
                                    cx,
                                )
                                .px(metrics::SPACE_8)
                                .child(if rtl {
                                    "قائمة مخصصة"
                                } else {
                                    "爵士黑胶转录"
                                }),
                            )
                            .child(
                                strip_tab_with_folder(
                                    "st-queue",
                                    if rtl {
                                        "قائمة الانتظار"
                                    } else {
                                        "待鉴真队列"
                                    },
                                    false,
                                    false,
                                    None,
                                    theme,
                                    cx,
                                )
                                .px(metrics::SPACE_8)
                                .child(if rtl {
                                    "قائمة الانتظار"
                                } else {
                                    "待鉴真队列"
                                }),
                            ),
                    ),
            );

        let menu_preview = div()
            .flex_row_dir(cx)
            .items_start()
            .gap(metrics::SPACE_12)
            .child(
                mono_menu_surface("b4-menu-main", theme)
                    .w(px(230.))
                    .child(mono_menu_section_label("b4-ms-1", "曲目操作", theme, cx))
                    .child(
                        MonoMenuRow::new("mr-play", "立即插播选中分轨", *theme)
                            .icon(IconName::Play),
                    )
                    .child(
                        MonoMenuRow::new("mr-edit", "编辑曲目属性...", *theme)
                            .icon(IconName::Pencil)
                            .trailing(MonoKbd::from_label("⌘I", *theme)),
                    )
                    .child(
                        MonoMenuRow::new("mr-transcode", "批量转码至预设", *theme)
                            .icon(IconName::Repeat)
                            .selected(true)
                            .trailing(
                                Icon::new(if rtl {
                                    IconName::ChevronLeft
                                } else {
                                    IconName::ChevronRight
                                })
                                .xsmall()
                                .text_color(theme.accent),
                            ),
                    )
                    .child(mono_menu_separator(theme))
                    .child(
                        MonoMenuRow::new("mr-remove", "从工作列表移除", *theme)
                            .icon(IconName::Trash)
                            .destructive(true),
                    ),
            )
            .child(
                mono_menu_surface("b4-menu-sub", theme)
                    .w(px(210.))
                    .child(mono_menu_section_label(
                        "b4-ms-2",
                        "二级级联菜单 · 28px",
                        theme,
                        cx,
                    ))
                    .child(
                        MonoMenuRow::new("mr-sub-1", "FLAC 无损 Level 8", *theme)
                            .checked(true)
                            .selected(true),
                    )
                    .child(MonoMenuRow::new("mr-sub-2", "ALAC Apple 无损", *theme).checked(false))
                    .child(MonoMenuRow::new("mr-sub-3", "MP3 CBR 320 kbps", *theme).checked(false)),
            );

        let pane_chrome = div()
            .flex_row_dir(cx)
            .gap(metrics::SPACE_14)
            .child(
                SurfaceCard::stage(*theme)
                    .id("b4-pane-sample")
                    .flex_1()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        PaneHeader::new("b4-ph-1", *theme)
                            .density(PaneHeaderDensity::Compact)
                            .icon(IconName::Activity)
                            .title(if rtl {
                                "محلل الطيف الصوتي"
                            } else {
                                "声学频谱分析仪"
                            })
                            .subtitle("FFT 4096 · Hann")
                            .trailing(OverflowMenuButton::new(
                                "b4-ph-more",
                                "选项",
                                *theme,
                                |m, _, _| m,
                            )),
                    )
                    .child(
                        div().p(metrics::SPACE_12).child(
                            DropZone::new("b4-dropzone", *theme)
                                .active(true)
                                .p(metrics::SPACE_16)
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(metrics::SPACE_6)
                                .child(
                                    Icon::new(IconName::Upload)
                                        .medium()
                                        .text_color(theme.accent),
                                )
                                .child(
                                    div()
                                        .text_size(metrics::FONT_SIZE_SM)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.fg)
                                        .child("拖拽无损音频或 .cue 分轨表至此处导入"),
                                )
                                .child(
                                    div()
                                        .text_size(metrics::FONT_SIZE_XS)
                                        .text_color(theme.fg_3)
                                        .child("支持 FLAC / ALAC / WAV / AIFF / DSD (DSF/DFF)"),
                                ),
                        ),
                    )
                    .child(
                        PaneFooter::new("b4-pf-1", *theme)
                            .leading(
                                div()
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .gap(metrics::SPACE_6)
                                    .child(StatusDot::new("pf-dot", theme.ok))
                                    .child(
                                        div()
                                            .font_family(theme::mono_font_family(cx))
                                            .text_size(metrics::FONT_SIZE_XS)
                                            .text_color(theme.fg_2)
                                            .child("FLAC 96k/24b → 64-bit PEQ → CoreAudio Hog"),
                                    ),
                            )
                            .trailing(
                                div()
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .gap(metrics::SPACE_6)
                                    .child(StatusDot::new("pf-mcp", theme.ok))
                                    .child(
                                        div()
                                            .text_size(metrics::FONT_SIZE_XS)
                                            .text_color(theme.fg_3)
                                            .child("MCP 3/3"),
                                    ),
                            ),
                    ),
            )
            .child(
                SurfaceCard::stage(*theme)
                    .id("b4-split-sample")
                    .w(px(360.))
                    .h(px(200.))
                    .overflow_hidden()
                    .child(
                        SplitPane::new("b4-split", *theme)
                            .primary_size(px(138.))
                            .primary(
                                div()
                                    .p(metrics::SPACE_10)
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_2)
                                    .child("SplitPane · Leading Rail (138px)"),
                            )
                            .secondary(
                                div()
                                    .p(metrics::SPACE_10)
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg)
                                    .child("SplitPane · Detail Workspace (flex_1)"),
                            ),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_14)
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_14)
                    .child(
                        div().flex_1().child(
                            self.section_box(
                                "b4-nav",
                                "NAVTABS · BREADCRUMB · UNDERLINETABS · SEGMENTEDTABS · TAB_STRIP",
                                theme,
                                div()
                                    .flex_row_dir(cx)
                                    .gap(metrics::SPACE_14)
                                    .child(nav_sidebar)
                                    .child(nav_right),
                            ),
                        ),
                    )
                    .child(div().w(px(490.)).child(self.section_box(
                        "b4-menus",
                        "MONOMENU + MONOSUBMENU (28PX ROWS · SYMMETRIC 6PX PAD)",
                        theme,
                        menu_preview,
                    ))),
            )
            .child(self.section_box(
                "b4-chrome",
                "PANEHEADER · DROPZONE · PANEFOOTER · SPLITPANE",
                theme,
                pane_chrome,
            ))
    }

    fn render_board_5(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let rtl = LayoutDirection::global(cx).is_rtl();
        let weak = cx.entity().downgrade();
        let weak_seg = weak.clone();
        let weak_rl = weak.clone();
        let weak_coll = weak.clone();

        let left_col = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_6)
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .items_center()
                            .justify_between()
                            .child(SectionHeader::new(
                                "b5-proxy-hdr",
                                if rtl {
                                    "إعدادات الوكيل (SETTINGSCARD)"
                                } else {
                                    "网络代理配置 (SETTINGSCARD · 末行无底线)"
                                },
                                *theme,
                            ))
                            .child(
                                StatusBadge::new(
                                    "b5-sc-ok",
                                    if rtl { "متصل" } else { "连接正常" },
                                    BadgeVariant::Ok,
                                    *theme,
                                )
                                .dot(true),
                            ),
                    )
                    .child(
                        SettingsCard::new("b5-settings-card", *theme)
                            .flush_margin()
                            .field_row(
                                FieldRow::new(
                                    "b5-fr-1",
                                    if rtl {
                                        "وضع الوكيل"
                                    } else {
                                        "代理模式"
                                    },
                                    *theme,
                                )
                                .control(
                                    MonoSegmentedTabs::new("b5-proxy-seg", *theme)
                                        .size(ControlSize::Compact)
                                        .selected_index(self.selected_segment_3)
                                        .tabs([
                                            MonoSegmentedTab::new("直连").id("p0"),
                                            MonoSegmentedTab::new("系统默认").id("p1"),
                                            MonoSegmentedTab::new("自定义").id("p2"),
                                        ])
                                        .on_select(move |idx, _, cx| {
                                            let _ = weak_seg.update(cx, |this, cx| {
                                                this.selected_segment_3 = idx;
                                                cx.notify();
                                            });
                                        }),
                                ),
                            )
                            .key_value_row(KeyValueRow::new(
                                "b5-kv-1",
                                if rtl {
                                    "الحالة"
                                } else {
                                    "系统代理状态"
                                },
                                if rtl {
                                    "متابعة إعدادات النظام تلقائياً"
                                } else {
                                    "自动跟随操作系统网络设置"
                                },
                                *theme,
                            ))
                            .field_row(
                                FieldRow::new(
                                    "b5-fr-3",
                                    if rtl {
                                        "فحص الاتصال"
                                    } else {
                                        "连通性检测"
                                    },
                                    *theme,
                                )
                                .control(
                                    MonoButton::new("b5-test-btn", "测试连接")
                                        .variant(MonoButtonVariant::Secondary)
                                        .size(ControlSize::Default)
                                        .build(theme, cx),
                                ),
                            ),
                    ),
            )
            .child(MetricStatRow::new(
                "b5-metrics",
                vec![
                    MetricStatCard::new("m1", "音频解码缓存", "342 MB", *theme),
                    MetricStatCard::new("m2", "离线语谱缓存", "1.48 GB", *theme),
                    MetricStatCard::new("m3", "封面缩略图", "86.4 MB", *theme),
                ],
            ))
            .child(
                RadioListCard::new(
                    "b5-radio-list",
                    "b5-radio-group",
                    "无缝播放策略",
                    vec![
                        RadioListOption::new(
                            "rl-0",
                            "关闭无缝切换",
                            0,
                            self.selected_radio_list == 0,
                        ),
                        RadioListOption::new(
                            "rl-1",
                            "智能交叉淡化 (Crossfade)",
                            1,
                            self.selected_radio_list == 1,
                        )
                        .badge("rl-1-b", "推荐", BadgeVariant::Ok),
                        RadioListOption::new(
                            "rl-2",
                            "整轨无缝直通 (Gapless PCM)",
                            2,
                            self.selected_radio_list == 2,
                        ),
                    ],
                    *theme,
                )
                .flush_margin()
                .footer_row(
                    FieldRow::new("rl-1-ms", "淡化时长", *theme)
                        .in_card()
                        .divider(false)
                        .control(StepperControl::new("rl-stepper", "4.0 s", *theme)),
                )
                .on_select(move |v, _, cx| {
                    let _ = weak_rl.update(cx, |this, cx| {
                        this.selected_radio_list = v;
                        cx.notify();
                    });
                }),
            );

        let right_col = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                CollectionToolbar::new(
                    "b5-col-bar",
                    "b5-add-prov",
                    if rtl {
                        "إضافة مزود"
                    } else {
                        "添加供应商"
                    },
                    *theme,
                )
                .inset_x(metrics::SPACE_0)
                .trailing(StatusBadge::new(
                    "b5-count",
                    "3 项",
                    BadgeVariant::Neutral,
                    *theme,
                )),
            )
            .child(
                CollectionCard::new("b5-col-card", *theme)
                    .inset_x(metrics::SPACE_0)
                    .row(
                        EntityListRow::new("er-1", "Anthropic Official", *theme)
                            .icon(IconName::Sparkles)
                            .title_badge(
                                StatusBadge::new("eb-1", "默认", BadgeVariant::Ok, *theme)
                                    .dot(true),
                            )
                            .subtitle("https://api.anthropic.com · 4 个模型")
                            .trailing(MonoSwitch::new("er-sw-1", *theme).checked(true))
                            .on_click(|_, _, _| {}),
                    )
                    .row(
                        EntityListRow::new("er-2", "OpenAI Enterprise", *theme)
                            .icon(IconName::Globe)
                            .title_badge(StatusBadge::new(
                                "eb-2",
                                "Responses",
                                BadgeVariant::Cue,
                                *theme,
                            ))
                            .subtitle("https://api.openai.com/v1 · 6 个模型")
                            .trailing(MonoSwitch::new("er-sw-2", *theme).checked(true))
                            .on_click(|_, _, _| {}),
                    )
                    .row(
                        EntityListRow::new("er-3", "Gemini Vertex Proxy", *theme)
                            .icon(IconName::Cpu)
                            .title_indicator(StatusDot::new("ed-3", theme.warn))
                            .subtitle("需要刷新凭据 · 2 个模型")
                            .on_click(|_, _, _| {}),
                    ),
            )
            .child(
                SurfaceCard::stage(*theme)
                    .id("b5-detail-wrap")
                    .h(px(360.))
                    .overflow_hidden()
                    .child(
                        DetailPageScaffold::new(
                            "b5-detail",
                            "b5-det-back",
                            if rtl {
                                "العودة"
                            } else {
                                "返回 MCP 列表"
                            },
                            "chrome-devtools",
                            "b5-det-scroll",
                            self.detail_scroll.clone(),
                            *theme,
                        )
                        .on_back(|_, _, _| {})
                        .icon(IconName::Plug)
                        .title_badge(
                            StatusBadge::new("det-ok", "已连接", BadgeVariant::Ok, *theme)
                                .dot(true),
                        )
                        .subtitle("https://127.0.0.1:9222/mcp · Streamable HTTP")
                        .tabs(
                            "det-tabs",
                            vec![
                                UnderlineTab::new("dt-0", "连接配置"),
                                UnderlineTab::new("dt-1", "可用工具与权限 (8)"),
                            ],
                            1,
                            |_, _, _| {},
                        )
                        .body_child(
                            CollapsibleCard::new(
                                "b5-coll",
                                "b5-coll-hdr",
                                "只读工具 (Read-only tools)",
                                self.collapsible_open,
                                *theme,
                            )
                            .summary("6 个工具")
                            .on_toggle(move |open, _, cx| {
                                let _ = weak_coll.update(cx, |this, cx| {
                                    this.collapsible_open = open;
                                    cx.notify();
                                });
                            })
                            .header_trailing(StatusBadge::new(
                                "coll-pol",
                                "需确认",
                                BadgeVariant::Warn,
                                *theme,
                            ))
                            .row(
                                div()
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .justify_between()
                                    .gap(metrics::SPACE_8)
                                    .child(
                                        div()
                                            .flex_row_dir(cx)
                                            .items_center()
                                            .gap(metrics::SPACE_8)
                                            .child(
                                                div()
                                                    .text_size(metrics::FONT_SIZE_SM)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.fg)
                                                    .child("Get console message"),
                                            )
                                            .child(InlineCodeChip::new("pageId: number", *theme)),
                                    )
                                    .child(StatusBadge::new(
                                        "t-allow",
                                        "自动放行",
                                        BadgeVariant::Ok,
                                        *theme,
                                    )),
                            ),
                        )
                        .body_child(LoadingRow::new(
                            "b5-loading",
                            "正在同步远端工具 Schema...",
                            *theme,
                        )),
                    ),
            );

        div()
            .flex_row_dir(cx)
            .items_start()
            .gap(metrics::SPACE_14)
            .child(left_col)
            .child(right_col)
    }

    fn render_board_6(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let weak_disc = weak.clone();

        let kv_table = KeyValueTable::new("b6-kv-table", *theme)
            .header(
                "kv-hdr",
                "kv-col-key",
                "kv-col-val",
                "标签名 (Field)",
                "数值 (双击或点击即编)",
            )
            .key_col_width(rems(136.0 / rv_core::REM_BASE_PX))
            .section("kv-sec-1", "核心元数据 (CORE METADATA)")
            .row(KeyValueTableRow::new(
                "kvr-1",
                "ARTIST",
                div()
                    .text_size(metrics::FONT_SIZE_SM)
                    .text_color(theme.fg)
                    .child("Glenn Gould"),
            ))
            .row(
                KeyValueTableRow::new(
                    "kvr-2",
                    "ALBUM",
                    div()
                        .text_size(metrics::FONT_SIZE_SM)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg)
                        .child("Goldberg Variations, BWV 988 (1981)"),
                )
                .active(true),
            )
            .row(KeyValueTableRow::new(
                "kvr-3",
                "DATE",
                div()
                    .font_family(theme::mono_font_family(cx))
                    .text_size(metrics::FONT_SIZE_SM)
                    .text_color(theme.fg_2)
                    .child("1981"),
            ))
            .section("kv-sec-2", "技术属性 (TECHNICAL)")
            .row(KeyValueTableRow::new(
                "kvr-4",
                "STREAM",
                div()
                    .font_family(theme::mono_font_family(cx))
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .child("FLAC · 96.0 kHz / 24-bit · 2,842 kbps · DR14"),
            ));

        let dt_col_preset = rems(120.0 / rv_core::REM_BASE_PX);
        let dt_col_prog = rems(104.0 / rv_core::REM_BASE_PX);
        let dt_col_status = rems(82.0 / rv_core::REM_BASE_PX);
        let data_table =
            DataTable::new(
                "b6-data-table",
                vec![
                    DataTableColumn::flex("c-track", "曲目"),
                    DataTableColumn::fixed("c-preset", "目标预设", dt_col_preset),
                    DataTableColumn::fixed("c-prog", "进度", dt_col_prog),
                    DataTableColumn::fixed("c-stat", "状态", dt_col_status).align_end(),
                ],
                *theme,
            )
            .row(
                div()
                    .h(metrics::CONTROL_H_MD)
                    .px(metrics::SPACE_12)
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        div()
                            .flex_1()
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg)
                            .child("01 · Aria (BWV 988)"),
                    )
                    .child(
                        div()
                            .w(dt_col_preset)
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_2)
                            .child("FLAC Level 8"),
                    )
                    .child(
                        div().w(dt_col_prog).child(
                            MonoProgress::new("dt-p1", *theme)
                                .value(100.0)
                                .size(MonoProgressSize::Xs)
                                .color(theme.ok),
                        ),
                    )
                    .child(div().w(dt_col_status).flex_row_dir(cx).justify_end().child(
                        StatusBadge::new("dt-b1", "已完成", BadgeVariant::Ok, *theme).dot(true),
                    )),
            )
            .row(
                div()
                    .h(metrics::CONTROL_H_MD)
                    .px(metrics::SPACE_12)
                    .bg(theme.bg_row_alt)
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        div()
                            .flex_1()
                            .text_size(metrics::FONT_SIZE_SM)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg)
                            .child("02 · Variation 1 a 1 Clav."),
                    )
                    .child(
                        div()
                            .w(dt_col_preset)
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_2)
                            .child("ALAC 24-bit"),
                    )
                    .child(
                        div().w(dt_col_prog).child(
                            MonoProgress::new("dt-p2", *theme)
                                .value(64.0)
                                .size(MonoProgressSize::Xs),
                        ),
                    )
                    .child(div().w(dt_col_status).flex_row_dir(cx).justify_end().child(
                        StatusBadge::new("dt-b2", "64%", BadgeVariant::Cue, *theme).mono(true),
                    )),
            )
            .row(
                div()
                    .h(metrics::CONTROL_H_MD)
                    .px(metrics::SPACE_12)
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        div()
                            .flex_1()
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg_2)
                            .child("03 · Variation 2 a 1 Clav."),
                    )
                    .child(
                        div()
                            .w(dt_col_preset)
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_3)
                            .child("Opus 160k"),
                    )
                    .child(
                        div().w(dt_col_prog).child(
                            MonoProgress::new("dt-p3", *theme)
                                .value(0.0)
                                .size(MonoProgressSize::Xs),
                        ),
                    )
                    .child(div().w(dt_col_status).flex_row_dir(cx).justify_end().child(
                        StatusBadge::new("dt-b3", "排队中", BadgeVariant::Neutral, *theme),
                    )),
            );

        let badges_alerts = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_10)
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_wrap()
                    .items_center()
                    .gap(metrics::SPACE_6)
                    .child(StatusBadge::new("sb-ok", "真无损", BadgeVariant::Ok, *theme).dot(true))
                    .child(
                        StatusBadge::new("sb-warn", "疑似升频", BadgeVariant::Warn, *theme)
                            .icon(IconName::TriangleAlert),
                    )
                    .child(
                        StatusBadge::new("sb-err", "削波告警", BadgeVariant::Err, *theme)
                            .icon(IconName::CircleAlert),
                    )
                    .child(
                        StatusBadge::new("sb-cue", "CUE 分轨", BadgeVariant::Cue, *theme)
                            .icon(IconName::Disc3),
                    )
                    .child(
                        StatusBadge::new("sb-neu", "24b / 96k", BadgeVariant::Neutral, *theme)
                            .mono(true),
                    ),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_wrap()
                    .items_center()
                    .gap(metrics::SPACE_6)
                    .child(MonoTagChip::new("tc-1", "ECM Records", *theme).on_close(
                        "tc-1-x",
                        "移除",
                        |_, _, _| {},
                    ))
                    .child(
                        MonoTagChip::new("tc-2", "1981 · Classical", *theme).on_close(
                            "tc-2-x",
                            "移除",
                            |_, _, _| {},
                        ),
                    )
                    .child(InlineCodeChip::new("REPLAYGAIN_TRACK_GAIN", *theme)),
            )
            .child(
                AlertBanner::new(
                    "ab-warn",
                    AlertTone::Warn,
                    "检测到 4 首 CUE 镜像缺失关联音频文件",
                    "原始 .flac 路径已变更，可运行扫描重映射自动修复曲目引用。",
                    *theme,
                )
                .compact(),
            )
            .child(
                AlertBanner::new(
                    "ab-err",
                    AlertTone::Err,
                    "FFmpeg 侧车未就绪 · 批量转码暂不可用",
                    "",
                    *theme,
                )
                .inline()
                .action(
                    MonoButton::new("ab-cfg", "配置路径")
                        .variant(MonoButtonVariant::DangerGhost)
                        .size(ControlSize::Compact)
                        .build(theme, cx),
                ),
            )
            .child(
                Disclosure::new("b6-disc", "b6-disc-trig", *theme)
                    .open(self.disclosure_open)
                    .label("FFprobe 原始流媒体元数据摘要")
                    .on_toggle(move |open, _, cx| {
                        let _ = weak_disc.update(cx, |this, cx| {
                            this.disclosure_open = open;
                            cx.notify();
                        });
                    })
                    .content(
                        div()
                            .font_family(theme::mono_font_family(cx))
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_2)
                            .child("codec=flac  fmt=s24  bits=24  rate=96000  md5=8f3c...d91a"),
                    ),
            );

        let chat_and_modal = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                ChatComposerBar::new("b6-chat-idle", *theme)
                    .textarea(&self.textarea_chat_idle)
                    .on_attach("b6-att-idle", "添加附件", false, |_, _, _| {})
                    .model_selector(
                        MonoButton::new("b6-model-idle", "Sonnet 4.6 · 高")
                            .variant(MonoButtonVariant::Ghost)
                            .size(ControlSize::Compact)
                            .build(theme, cx),
                    )
                    .action_state(ChatComposerActionState::Disabled),
            )
            .child(
                ChatComposerBar::new("b6-chat-active", *theme)
                    .focused(true)
                    .chip(
                        ChatContextChip::new("cc-1", "已选择 32 首曲目", *theme)
                            .icon(IconName::ListMusic)
                            .on_remove("cc-1-x", "移除", |_, _, _| {}),
                    )
                    .chip(
                        ChatContextChip::new("cc-2", "技能: 专辑元数据整理", *theme)
                            .icon(IconName::Sparkles)
                            .variant(BadgeVariant::Cue)
                            .on_remove("cc-2-x", "移除", |_, _, _| {}),
                    )
                    .textarea(&self.textarea_chat_active)
                    .on_attach("b6-att-act", "添加附件", false, |_, _, _| {})
                    .model_selector(
                        MonoButton::new("b6-model-act", "Sonnet 4.6 · 高")
                            .variant(MonoButtonVariant::Ghost)
                            .size(ControlSize::Compact)
                            .build(theme, cx),
                    )
                    .action_state(ChatComposerActionState::StreamingStop),
            )
            .child(
                SurfaceCard::elevated(*theme)
                    .id("b6-modal-card")
                    .p(metrics::SPACE_16)
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_12)
                    .child(
                        ModalHeader::new("清空离线语谱与封面缓存?", *theme)
                            .description(
                                "将释放 1.84 GB 磁盘空间，原始音频文件与曲库元数据不受任何影响。",
                            )
                            .close_button("b6-modal-x", "关闭", |_, _| {}),
                    )
                    .child(
                        ModalFooter::new()
                            .child(
                                MonoButton::new("b6-modal-cancel", "取消")
                                    .variant(MonoButtonVariant::Secondary)
                                    .build(theme, cx),
                            )
                            .child(
                                MonoButton::new("b6-modal-confirm", "确认清空")
                                    .variant(MonoButtonVariant::Danger)
                                    .build(theme, cx),
                            ),
                    ),
            )
            .child(
                SurfaceCard::subtle(*theme).id("b6-empty-card").child(
                    EmptyState::new(
                        "b6-empty",
                        IconName::Music,
                        "未选中曲目",
                        "在曲库单击任意行以检视歌词与属性标签",
                        *theme,
                    )
                    .density(EmptyDensity::Compact),
                ),
            );

        div()
            .flex_row_dir(cx)
            .items_start()
            .gap(metrics::SPACE_14)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_12)
                    .child(
                        self.section_box(
                            "b6-kv",
                            "KEYVALUETABLE (FOOBAR2000 2-COL) & DATATABLE (TRANSCODE QUEUE)",
                            theme,
                            div()
                                .flex()
                                .flex_col()
                                .gap(metrics::SPACE_12)
                                .child(kv_table)
                                .child(data_table),
                        ),
                    )
                    .child(self.section_box(
                        "b6-badges",
                        "STATUSBADGE · TAGCHIP · ALERTBANNER · DISCLOSURE",
                        theme,
                        badges_alerts,
                    )),
            )
            .child(div().w(px(520.)).child(self.section_box(
                "b6-chat-modal",
                "CHATCOMPOSERBAR · MODALHEADER/FOOTER · EMPTYSTATE",
                theme,
                chat_and_modal,
            )))
    }

    fn render_board_7(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let skeletons = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_12)
                    .child(MonoSkeleton::circle("b7-sk-circle", px(36.)).theme(*theme))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_6)
                            .child(MonoSkeleton::line("b7-sk-line1").theme(*theme))
                            .child(
                                MonoSkeleton::line("b7-sk-line2")
                                    .width(px(180.))
                                    .theme(*theme),
                            ),
                    ),
            )
            .child(
                MonoSkeletonParagraph::new("b7-sk-para")
                    .lines(3)
                    .theme(*theme),
            )
            .child(MonoSkeletonRow::new("b7-sk-row").theme(*theme))
            .child(
                MonoSkeleton::card("b7-sk-card")
                    .height(px(64.))
                    .theme(*theme),
            );

        let path_pickers = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_10)
            .child(
                FormField::new("归档监听目录 (Watched Folder)", *theme)
                    .id("b7-ff-watch")
                    .control(
                        PathPickerField::new("b7-path-valid", *theme)
                            .mode(PathMode::Folder)
                            .path("/Volumes/StudioRAID/MasterArchive/Classical/Bach/1981_Goldberg_96k24b")
                            .status(PathStatus::Valid)
                            .show_valid_badge(true)
                            .status_label("可读写 · 1,428 曲")
                            .browse_label("选择目录")
                            .copyable(true)
                            .clearable(true)
                            .on_browse(|_, _| {})
                            .on_reveal(|_, _| {})
                            .on_clear(|_, _| {}),
                    ),
            )
            .child(
                FormField::new("转码输出目标 (路径不存在告警)", *theme)
                    .id("b7-ff-warn")
                    .control(
                        PathPickerField::new("b7-path-warn", *theme)
                            .mode(PathMode::Folder)
                            .path("/Volumes/OfflineNAS/Exports/ALAC")
                            .status(PathStatus::Missing)
                            .status_label("卷未挂载")
                            .browse_label("浏览")
                            .on_browse(|_, _| {}),
                    ),
            )
            .child(
                FormField::new("FFmpeg Sidecar 可执行文件", *theme)
                    .id("b7-ff-err")
                    .control(
                        PathPickerField::new("b7-path-err", *theme)
                            .mode(PathMode::File)
                            .placeholder("拖放 ffmpeg 二进制文件或点击浏览...")
                            .status(PathStatus::Unreadable)
                            .status_label("未找到")
                            .browse_label("浏览文件")
                            .on_browse(|_, _| {}),
                    ),
            );

        let number_and_forms = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                FieldSet::new(*theme)
                    .id("b7-fieldset")
                    .legend("DSP 重采样与缓冲参数 (MONONUMBERINPUT + FORMFIELD)")
                    .description("支持 Shift×10 / Alt×0.1 步进、标签横向拖拽调值与严格失焦钳位")
                    .child(
                        FieldGroup::new(*theme).children([
                            FormField::new("目标采样率", *theme)
                                .id("b7-ff-sr")
                                .required(true)
                                .layout(FormFieldLayout::Horizontal)
                                .label_width(px(110.))
                                .control(
                                    MonoNumberInput::new(&self.num_sample_rate, *theme)
                                        .id("b7-num-sr")
                                        .min(44_100.0)
                                        .max(384_000.0)
                                        .step(48_000.0)
                                        .unit("Hz")
                                        .clamp_behavior(ClampBehavior::Blur)
                                        .scrub_label("采样率"),
                                )
                                .into_any_element(),
                            FormField::new("硬件缓冲", *theme)
                                .id("b7-ff-buf")
                                .layout(FormFieldLayout::Horizontal)
                                .label_width(px(110.))
                                .message(FieldMessage::Ok("推荐 8.0–24.0 ms (独占核心音频)".into()))
                                .control(
                                    MonoNumberInput::new(&self.num_buffer_ms, *theme)
                                        .id("b7-num-buf")
                                        .min(2.0)
                                        .max(200.0)
                                        .step(0.5)
                                        .precision(1)
                                        .unit("ms")
                                        .controls_right(),
                                )
                                .into_any_element(),
                            FormField::new("前级增益", *theme)
                                .id("b7-ff-gain")
                                .layout(FormFieldLayout::Horizontal)
                                .label_width(px(110.))
                                .message(FieldMessage::Warn("负增益防止重采样真峰值削波".into()))
                                .control(
                                    MonoNumberInput::new(&self.num_gain_db, *theme)
                                        .id("b7-num-gain")
                                        .min(-24.0)
                                        .max(12.0)
                                        .step(0.5)
                                        .precision(1)
                                        .unit("dB")
                                        .status(FieldStatus::Warn),
                                )
                                .into_any_element(),
                        ]),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_10)
                    .child(
                        Divider::horizontal(*theme)
                            .label("LABELED DIVIDER · START")
                            .label_align(DividerLabelAlign::Start),
                    )
                    .child(
                        Divider::horizontal(*theme)
                            .tone(DividerTone::Strong)
                            .label("CENTER · DASHED")
                            .label_align(DividerLabelAlign::Center)
                            .dashed(true),
                    )
                    .child(
                        Divider::horizontal(*theme)
                            .label("END ALIGNED")
                            .label_align(DividerLabelAlign::End),
                    ),
            );

        div()
            .flex_row_dir(cx)
            .items_start()
            .gap(metrics::SPACE_14)
            .child(
                div()
                    .w(px(560.))
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_12)
                    .child(self.section_box(
                        "b7-skel-box",
                        "MONOSKELETON (LINE · CIRCLE · PARAGRAPH · ROW · CARD)",
                        theme,
                        skeletons,
                    ))
                    .child(self.section_box(
                        "b7-path-box",
                        "PATHPICKERFIELD (MIDDLE-TRUNCATE · STATUS · REVEAL · CLEAR)",
                        theme,
                        path_pickers,
                    )),
            )
            .child(div().flex_1().child(self.section_box(
                "b7-num-box",
                "MONONUMBERINPUT · FORMFIELD HORIZONTAL · LABELED DIVIDERS",
                theme,
                number_and_forms,
            )))
    }

    fn render_board_8(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let eq_labels = [
            "32", "64", "125", "250", "500", "1k", "2k", "4k", "8k", "16k",
        ];
        let faders = self
            .eq_bands
            .iter()
            .zip(eq_labels.iter())
            .enumerate()
            .map(|(ix, (&gain, &freq))| {
                VerticalFader::new(("b8-eq", ix), freq, gain, -12.0, 12.0, *theme)
                    .value_label(format!("{gain:+.1}"))
                    .bipolar_origin(Some(0.0))
                    .default_value(0.0)
                    .step(0.5)
                    .track_height(px(148.))
                    .disabled(ix == 9)
            })
            .collect();
        let fader_bank = VerticalFaderBank::new("b8-eq-bank", faders, *theme);

        let sliders = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                FormField::new(
                    "双极声像平衡 (Bipolar Center-Origin · Alt+Click 复位)",
                    *theme,
                )
                .control(
                    TrackSlider::new("b8-pan", &self.slider_bipolar_pan, "Pan", *theme)
                        .tone(TrackSliderTone::Playback)
                        .thumb_alignment(ThumbAlignment::Contain)
                        .bipolar_origin(Some(0.0))
                        .default_value(0.0)
                        .always_show_thumb(true),
                ),
            )
            .child(
                FormField::new(
                    "无溢出拇指音量 (ThumbAlignment::Contain · Zero Overhang)",
                    *theme,
                )
                .control(
                    TrackSlider::new("b8-vol", &self.slider_contain_vol, "Volume", *theme)
                        .tone(TrackSliderTone::Volume)
                        .thumb_alignment(ThumbAlignment::Contain)
                        .default_value(80.0)
                        .always_show_thumb(true),
                ),
            )
            .child(
                FormField::new("独占直通锁定 (Locked 0.0 dBFS)", *theme).control(
                    TrackSlider::new("b8-lock", &self.slider_locked, "Locked", *theme)
                        .tone(TrackSliderTone::Volume)
                        .locked_zero_dbfs(true)
                        .always_show_thumb(true),
                ),
            );

        let progress_origins = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_10)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_4)
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_2)
                            .child("Origin::Start (64% · Buffered 88%)"),
                    )
                    .child(
                        MonoProgress::new("b8-prog-start", *theme)
                            .value(64.0)
                            .buffered_value(88.0)
                            .size(MonoProgressSize::Md),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_4)
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_2)
                            .child("Origin::End (剩余缓冲 35%)"),
                    )
                    .child(
                        MonoProgress::new("b8-prog-end", *theme)
                            .origin(MonoProgressOrigin::End)
                            .value(35.0)
                            .color(theme.ok)
                            .size(MonoProgressSize::Md),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_4)
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_2)
                            .child("Origin::Center (双极相位/电平 +76%)"),
                    )
                    .child(
                        MonoProgress::new("b8-prog-center", *theme)
                            .origin(MonoProgressOrigin::Center)
                            .value(76.0)
                            .size(MonoProgressSize::Md),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_4)
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_2)
                            .child("Indeterminate (扫描任务进行中)"),
                    )
                    .child(
                        MonoProgress::new("b8-prog-indet", *theme)
                            .loading(true)
                            .size(MonoProgressSize::Sm),
                    ),
            );

        let split_container = SurfaceCard::recessed(*theme)
            .id("b8-split-shell")
            .h(px(260.))
            .overflow_hidden()
            .child(
                SplitPane::new("b8-split-pane", *theme)
                    .state(self.split_demo.clone())
                    .accessibility_label("DSP Chain Split")
                    .primary(
                        ScrollArea::new("b8-scroll-l", self.scroll_primary.clone())
                            .p(metrics::SPACE_10)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(metrics::SPACE_6)
                                    .child(SectionHeader::new("b8-sl-h", "ACTIVE DSP CHAIN", *theme))
                                    .children(
                                        [
                                            ("01", "SoX VHQ Resampler · 96 kHz"),
                                            ("02", "10-Band Parametric EQ"),
                                            ("03", "Bauer Stereophonic Crossfeed"),
                                            ("04", "TPDF 24-bit Dither"),
                                            ("05", "True-Peak Limiter (-0.3 dBTP)"),
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .map(|(i, (idx, name))| {
                                            EntityListRow::new(("b8-dsp", i), name, *theme)
                                                .selected(i == 1)
                                                .trailing(
                                                    StatusBadge::new(
                                                        format!("b8-dsp-b-{i}"),
                                                        idx,
                                                        if i == 1 {
                                                            BadgeVariant::Cue
                                                        } else {
                                                            BadgeVariant::Neutral
                                                        },
                                                        *theme,
                                                    )
                                                    .mono(true)
                                                    .size(BadgeSize::Xs),
                                                )
                                        }),
                                    ),
                            ),
                    )
                    .secondary(
                        ScrollArea::new("b8-scroll-r", self.scroll_secondary.clone())
                            .p(metrics::SPACE_12)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(metrics::SPACE_8)
                                    .child(SectionHeader::new(
                                        "b8-sr-h",
                                        "INTERACTIVE SPLITPANE (9PX HANDLE · DOUBLE-CLICK RESET)",
                                        *theme,
                                    ))
                                    .child(
                                        div()
                                            .text_size(metrics::FONT_SIZE_SM)
                                            .text_color(theme.fg_2)
                                            .child(
                                                "左右拖拽中间分隔线或聚焦后使用方向键 / Home / End 调整比例；双击复位默认 38%，拖拽中按 Escape 立即撤销。",
                                            ),
                                    )
                                    .child(progress_origins),
                            ),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_14)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_start()
                    .gap(metrics::SPACE_14)
                    .child(div().flex_1().child(self.section_box(
                        "b8-eq-box",
                        "VERTICALFADERBANK (BIPOLAR ±12 dB · SHIFT 0.1× · FLOATING READOUT)",
                        theme,
                        fader_bank,
                    )))
                    .child(div().w(px(500.)).child(self.section_box(
                        "b8-sl-box",
                        "TRACKSLIDER (BIPOLAR CENTER-ORIGIN · CONTAIN THUMB · LOCKED)",
                        theme,
                        sliders,
                    ))),
            )
            .child(self.section_box(
                "b8-split-box",
                "DRAGGABLE SPLITPANE · SCROLLAREA · MONOPROGRESS ORIGINS",
                theme,
                split_container,
            ))
    }

    fn render_board_9(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let sorted_table = DataTable::new(
            "b9-dt",
            vec![
                DataTableColumn::flex("title", "曲目标题").sortable(true),
                DataTableColumn::fixed("codec", "编码格式", rems(6.5)).sortable(true),
                DataTableColumn::fixed("dr", "动态范围", rems(5.5))
                    .align_end()
                    .sortable(true),
                DataTableColumn::fixed("status", "核验", rems(5.5)).align_end(),
            ],
            *theme,
        )
        .header_id("b9-dt-hdr")
        .density(TableDensity::Compact)
        .sorts(vec![ColumnSort::asc("title"), ColumnSort::desc("dr")])
        .row(
            DataTableRow::new("b9-dt-r0", *theme)
                .density(TableDensity::Compact)
                .playing(true)
                .child(div().flex_1().truncate().child("01 · Aria (BWV 988)"))
                .child(
                    div()
                        .w(rems(6.5))
                        .text_color(theme.fg_2)
                        .child("FLAC 96/24"),
                )
                .child(div().w(rems(5.5)).flex().justify_end().child("DR14"))
                .child(
                    div().w(rems(5.5)).flex().justify_end().child(
                        StatusBadge::new("b9-st0", "真无损", BadgeVariant::Ok, *theme)
                            .size(BadgeSize::Xs),
                    ),
                ),
        )
        .row(
            DataTableRow::new("b9-dt-r1", *theme)
                .density(TableDensity::Compact)
                .selected(true)
                .child(div().flex_1().truncate().child("02 · Variatio 1 a 1 Clav."))
                .child(
                    div()
                        .w(rems(6.5))
                        .text_color(theme.fg_2)
                        .child("ALAC 96/24"),
                )
                .child(div().w(rems(5.5)).flex().justify_end().child("DR13"))
                .child(
                    div().w(rems(5.5)).flex().justify_end().child(
                        StatusBadge::new("b9-st1", "真无损", BadgeVariant::Ok, *theme)
                            .size(BadgeSize::Xs),
                    ),
                ),
        )
        .row(
            DataTableRow::new("b9-dt-r2", *theme)
                .density(TableDensity::Compact)
                .striped(true)
                .child(div().flex_1().truncate().child("03 · Variatio 2 a 1 Clav."))
                .child(div().w(rems(6.5)).text_color(theme.fg_2).child("DSD64 DSF"))
                .child(div().w(rems(5.5)).flex().justify_end().child("DR15"))
                .child(
                    div().w(rems(5.5)).flex().justify_end().child(
                        StatusBadge::new("b9-st2", "待检", BadgeVariant::Warn, *theme)
                            .size(BadgeSize::Xs),
                    ),
                ),
        )
        .row(
            DataTableRow::new("b9-dt-r3", *theme)
                .density(TableDensity::Compact)
                .divider(false)
                .disabled(true)
                .child(div().flex_1().truncate().child("04 · Missing Source Track"))
                .child(div().w(rems(6.5)).text_color(theme.fg_3).child("WAV"))
                .child(div().w(rems(5.5)).flex().justify_end().child("—"))
                .child(
                    div().w(rems(5.5)).flex().justify_end().child(
                        StatusBadge::new("b9-st3", "离线", BadgeVariant::Err, *theme)
                            .size(BadgeSize::Xs),
                    ),
                ),
        );

        let kv_inline = KeyValueTable::new("b9-kv", *theme)
            .header(
                "b9-kv-hdr",
                "b9-kv-k",
                "b9-kv-v",
                "字段名",
                "批量编辑值 (32 首曲目)",
            )
            .row(
                KeyValueTableRow::new("b9-kv-r0", "ALBUMARTIST", div().child("Glenn Gould"))
                    .selected(true)
                    .editable(true)
                    .editing(true)
                    .edit_input(&self.kv_inline_input),
            )
            .row(KeyValueTableRow::multiple_values(
                "b9-kv-r1",
                "TITLE",
                "<multiple values>",
                *theme,
            ))
            .row(KeyValueTableRow::new(
                "b9-kv-r2",
                "DATE",
                div().text_color(theme.fg).child("1981"),
            ));

        let loading_and_badges = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_wrap()
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        MonoButton::new("b9-btn-load-p", "应用转码预设")
                            .variant(MonoButtonVariant::Primary)
                            .build(theme, cx)
                            .loading(true)
                            .loading_placement(MonoButtonLoadingPlacement::Overlay),
                    )
                    .child(
                        MonoButton::new("b9-btn-load-s", "同步远程技能")
                            .variant(MonoButtonVariant::Secondary)
                            .icon(IconName::RefreshCw)
                            .build(theme, cx)
                            .loading(true)
                            .loading_placement(MonoButtonLoadingPlacement::Start),
                    )
                    .child(
                        MonoButton::new("b9-btn-dis-focus", "禁用但可聚焦")
                            .variant(MonoButtonVariant::Secondary)
                            .build(theme, cx)
                            .disabled(true)
                            .focusable_when_disabled(true),
                    ),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_wrap()
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        StatusBadge::new("b9-cnt-99", "", BadgeVariant::Cue, *theme)
                            .size(BadgeSize::Xs)
                            .count(142, 99),
                    )
                    .child(
                        StatusBadge::new("b9-cnt-ok", "MCP", BadgeVariant::Ok, *theme)
                            .size(BadgeSize::Sm)
                            .dot(true),
                    )
                    .child(
                        MonoTagChip::new("b9-tag-1", "FLAC · 96kHz", *theme)
                            .variant(BadgeVariant::Cue)
                            .on_close("b9-tag-1-x", "移除", |_, _, _| {}),
                    )
                    .child(MonoTagChip::new("b9-tag-dis", "只读内置", *theme).disabled(true))
                    .child(MonoKbdGroup::new(*theme).strokes([
                        Keystroke::parse("cmd-shift-p").expect("valid shortcut"),
                        Keystroke::parse("cmd-k").expect("valid shortcut"),
                    ])),
            )
            .child(
                AlertBanner::new(
                    "b9-edge-banner",
                    AlertTone::Warn,
                    "检测到 2 个远程 MCP 服务响应超时",
                    "底部状态栏指示灯已切换为黄色，可点击重新握手机制或切换全局代理模式。",
                    *theme,
                )
                .banner(),
            )
            .child(
                CollapsibleCard::new(
                    "b9-cc-open",
                    "b9-cc-open-h",
                    "只读 MCP 工具集 (Expanded)",
                    true,
                    *theme,
                )
                .summary("4 个工具")
                .row(
                    div()
                        .w_full()
                        .flex_row_dir(cx)
                        .items_center()
                        .justify_between()
                        .child(InlineCodeChip::new("search_library_tracks", *theme))
                        .child(
                            StatusBadge::new("b9-cc-b1", "自动允许", BadgeVariant::Ok, *theme)
                                .size(BadgeSize::Xs),
                        ),
                ),
            )
            .child(
                CollapsibleCard::new(
                    "b9-cc-dis",
                    "b9-cc-dis-h",
                    "写操作工具集 (Disabled · Read-Only)",
                    false,
                    *theme,
                )
                .summary("已锁定")
                .disabled(true),
            );

        div()
            .flex_row_dir(cx)
            .items_start()
            .gap(metrics::SPACE_14)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_12)
                    .child(self.section_box(
                        "b9-dt-box",
                        "DATATABLE (MULTI-SORT 1..=3 · COMPACT DENSITY · PLAYING/SELECTED)",
                        theme,
                        sorted_table,
                    ))
                    .child(self.section_box(
                        "b9-kv-box",
                        "KEYVALUETABLE (ACTIVE INLINE EDIT · <MULTIPLE VALUES>)",
                        theme,
                        kv_inline,
                    )),
            )
            .child(div().w(px(540.)).child(self.section_box(
                "b9-states-box",
                "OVERLAY LOADING · BADGE COUNT 99+ · EDGE BANNER · COLLAPSIBLECARD",
                theme,
                loading_and_badges,
            )))
    }
}

impl Render for GalleryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ShellTheme::global(cx).theme;
        let body = match self.board {
            Board::TokensSurfaces => self.render_board_1(&theme, cx).into_any_element(),
            Board::ButtonsActions => self.render_board_2(&theme, cx).into_any_element(),
            Board::InputsControls => self.render_board_3(&theme, cx).into_any_element(),
            Board::NavMenusChrome => self.render_board_4(&theme, cx).into_any_element(),
            Board::SettingsCollections => self.render_board_5(&theme, cx).into_any_element(),
            Board::TablesBadgesChat => self.render_board_6(&theme, cx).into_any_element(),
            Board::SkeletonPathsForms => self.render_board_7(&theme, cx).into_any_element(),
            Board::PrecisionDawSplit => self.render_board_8(&theme, cx).into_any_element(),
            Board::TablesOverlaysStates => self.render_board_9(&theme, cx).into_any_element(),
        };
        div()
            .id("rv-ui-kit-gallery-root")
            .test_support()
            .size_full()
            .bg(theme.bg_chrome)
            .text_color(theme.fg)
            .font_family(theme::ui_font_family(cx))
            .p(metrics::SPACE_20)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_16)
            .child(self.render_board_header(&theme, cx))
            .child(div().flex_1().min_h(px(0.)).child(body))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn snap_all_boards(out_dir: &Path) {
    let started = Instant::now();
    std::fs::create_dir_all(out_dir).expect("create gallery output dir");

    let mut cx = gpui_kit::HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(ReelvoxAssets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        rv_components::init(cx);
        cx.set_reduce_motion(true);
    });

    let mut jobs: Vec<(Board, bool, Locale, &'static str)> = Vec::new();
    for board in Board::ALL {
        jobs.push((board, false, Locale::ZhHans, "light"));
        jobs.push((board, true, Locale::ZhHans, "dark"));
    }
    jobs.push((Board::NavMenusChrome, false, Locale::Ar, "ar-rtl"));
    jobs.push((Board::SettingsCollections, false, Locale::Ar, "ar-rtl"));
    jobs.push((Board::SkeletonPathsForms, false, Locale::Ar, "ar-rtl"));
    jobs.push((Board::PrecisionDawSplit, false, Locale::Ar, "ar-rtl"));

    for (board, dark, locale, suffix) in jobs {
        let (w, h) = board.size();
        cx.update(|cx| {
            let pref = if dark {
                ThemePreference::Dark
            } else {
                ThemePreference::Light
            };
            theme::apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                pref,
                locale,
                dark,
                UiFontSize::Default,
                cx,
            );
        });
        let handle: gpui_kit::AnyWindowHandle = cx
            .open_window(size(px(w), px(h)), |window, cx| {
                let view = cx.new(|cx| {
                    GalleryView::new(
                        board,
                        ColorThemeId::ArchivalStone,
                        dark,
                        locale,
                        false,
                        window,
                        cx,
                    )
                });
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .expect("open offscreen gallery window")
            .into();
        for _ in 0..2 {
            cx.update_window(handle, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .expect("draw gallery frame");
        }
        let img = cx
            .capture_screenshot(handle)
            .expect("capture gallery screenshot");
        let path = out_dir.join(format!("{}-{suffix}.png", board.slug()));
        img.save(&path).expect("save gallery PNG");
        let (pw, ph) = img.dimensions();
        println!("gallery: captured {} ({pw}x{ph})", path.display());
    }
    println!(
        "gallery: completed all boards in {:.0}ms",
        started.elapsed().as_secs_f64() * 1000.0
    );
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn snap_all_boards(_out_dir: &Path) {
    eprintln!("gallery: offscreen GPU capture is only supported on macOS and Linux");
    std::process::exit(1);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut snap_all: Option<PathBuf> = None;
    let mut board = Board::TokensSurfaces;
    let mut dark = false;
    let mut locale = Locale::ZhHans;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--snap-all" => {
                let dir = args
                    .next()
                    .expect("--snap-all requires an output directory");
                snap_all = Some(PathBuf::from(dir));
            }
            "--board" => {
                let n: usize = args
                    .next()
                    .expect("--board requires 1..6")
                    .parse()
                    .expect("--board must be an integer 1..6");
                board = Board::from_index(n.saturating_sub(1));
            }
            "--theme" => {
                dark = args.next().as_deref() == Some("dark");
            }
            "--locale" => {
                locale = match args.next().as_deref() {
                    Some("ar") => Locale::Ar,
                    Some("en-US") | Some("en") => Locale::EnUs,
                    _ => Locale::ZhHans,
                };
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }

    if let Some(dir) = snap_all {
        snap_all_boards(&dir);
        return;
    }

    gpui_kit::application()
        .with_assets(ReelvoxAssets)
        .run(move |cx: &mut App| {
            rv_components::init(cx);
            let pref = if dark {
                ThemePreference::Dark
            } else {
                ThemePreference::Light
            };
            theme::apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                pref,
                locale,
                dark,
                UiFontSize::Default,
                cx,
            );
            let (w, h) = board.size();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(w), px(h)),
                    })),
                    ..WindowOptions::default()
                },
                cx,
                move |window, cx| {
                    cx.new(|cx| {
                        GalleryView::new(
                            board,
                            ColorThemeId::ArchivalStone,
                            dark,
                            locale,
                            true,
                            window,
                            cx,
                        )
                    })
                },
            )
            .detach_and_log_err(cx);
        });
}
