#![forbid(unsafe_code)]
//! Archival matte styled GPUI components for Reelvox built on `rv-ui-kit` and `gpui-base`.

macro_rules! builder_setters {
    ($($tt:tt)*) => { rv_ui_kit::builder_setters!($($tt)*); };
}

macro_rules! delegate_inner {
    ($($tt:tt)*) => { rv_ui_kit::delegate_inner!($($tt)*); };
}

macro_rules! impl_debug_non_exhaustive {
    ($($tt:tt)*) => { rv_core::impl_debug_non_exhaustive!($($tt)*); };
}

macro_rules! impl_styled {
    ($($tt:tt)*) => { rv_ui_kit::impl_styled!($($tt)*); };
}

macro_rules! impl_parent_element {
    ($($tt:tt)*) => { rv_ui_kit::impl_parent_element!($($tt)*); };
}

pub mod anchored_popover;
pub mod app_menu_bar;
pub mod badges;
pub mod brand_mark;
pub mod breadcrumb;
pub mod button;
pub mod chat_composer_bar;
pub mod checkbox;
pub mod chrome;
pub mod clipboard;
pub mod code_card;
pub mod collection;
pub mod command;
pub mod compact_select;
pub mod confirm_dialog;
pub mod context_popup;
pub mod control_size;
pub mod cover_art;
pub mod data_table;
pub mod disclosure;
pub mod empty_state;
pub mod inline_confirm;
pub mod input;
pub mod interactive_surface;
pub mod kbd;
pub mod markdown;
pub mod marquee_text;
pub mod menu;
pub mod menu_row;
pub mod modal_dialog;
pub mod number_input;
pub mod panel;
pub mod path_picker;
pub mod plot_canvas;
pub mod progress;
pub mod reveal_actions;
pub mod segmented_tabs;
pub mod select;
pub mod selectable_card;
pub mod settings_layout;
pub mod skeleton;
pub mod slider;
pub mod spinner;
pub mod springboard;
pub mod surface_card;
pub mod switch;
pub mod tabs;
pub mod toast;
pub mod toggle_chip;
pub mod tooltip;
pub mod vertical_fader;

pub use anchored_popover::{AnchoredPopover, PopoverAlign, PopoverBackdrop};
pub use app_menu_bar::{MonoAppMenu, MonoAppMenuBar};
pub use badges::{
    AlertBanner, AlertTone, BadgeSize, BadgeVariant, InlineCodeChip, MonoTagChip, StatusBadge,
    StatusDot, StatusDotSize,
};
pub use brand_mark::BrandMark;
pub use breadcrumb::{Crumb, MonoBreadcrumb};
pub use button::{
    BuiltButton, MonoButton, MonoButtonLoadingPlacement, MonoButtonVariant, MonoDropdownButton,
};
pub use chat_composer_bar::{ChatComposerActionState, ChatComposerBar, ChatContextChip};
pub use checkbox::{CheckboxState, MonoCheckbox};
pub use chrome::{
    Divider, DividerLabelAlign, DividerOrientation, DividerTone, DropZone, FieldGroup,
    FieldMessage, FieldSet, FormField, FormFieldLayout, IconTile, IconTileSize, OverflowMenuButton,
    PaneFooter, PaneHeader, PaneHeaderDensity, ScrollArea, ScrollAreaAxes, ScrollAreaVisibility,
    SplitPane, SplitPaneHandle, SplitPaneState,
};
pub use clipboard::MonoClipboard;
pub use code_card::CodeCard;
pub use collection::{
    CollectionCard, CollectionToolbar, DetailPageScaffold, EntityListRow, LoadingRow,
};
pub use command::{CommandPage, CommandState, MonoCommand, MonoCommandGroup, MonoCommandItem};
pub use compact_select::{MonoDropdownSelect, SelectOption, compact_select, compact_select_end};
pub use confirm_dialog::ConfirmDialog;
pub use context_popup::ContextPopup;
pub use control_size::ControlSize;
pub use cover_art::{CoverArt, CoverSize, cover_placeholder};
pub use data_table::{
    CollapsibleCard, ColumnSort, DataTable, DataTableColumn, DataTableRow, InlineCellEditState,
    KeyValueTable, KeyValueTableEntry, KeyValueTableRow, SelectionMode, SortDirection,
    TableDensity, TableSelectionState, update_multi_sort,
};
pub use disclosure::{Disclosure, DisclosureChevron, disclosure_chevron};
pub use empty_state::{EmptyDensity, EmptyMedia, EmptyState, EmptySurface};
pub use inline_confirm::InlineConfirm;
pub use input::{
    FieldStatus, InputEditsEvent, InputEvent, InputState, MaskPattern, MonoInput, MonoTextarea,
    TextareaHeight, TextareaState, ime_marked_utf16_range, is_ime_composing,
};
pub use interactive_surface::{InteractiveSurface, StatusBarTrigger};
pub use kbd::{MonoKbd, MonoKbdGroup};
pub use markdown::{
    CodeBlock, FocusRevealLink, MarkdownText, TableData, TextView, TextViewState, TextViewStyle,
};
pub use marquee_text::MarqueeText;
pub use menu::{MenuInitialSelection, MonoMenu, MonoMenuEntry, MonoPopupMenu, MonoSubmenu};
pub use menu_row::{
    MonoMenuRow, MonoPopupMenuItem, ScrollMenuRow, mono_menu_section_label, mono_menu_separator,
    mono_menu_surface, mono_popup_menu_header, move_menu_focus, scroll_menu_row,
};
pub use modal_dialog::{
    ModalDialog, ModalFooter, ModalHeader, ModalMode, drawer_backdrop, drawer_scrim,
};
pub use number_input::{ClampBehavior, MonoNumberInput};
pub use panel::{
    FieldLabel, FieldRow, FieldRowDensity, FieldRowInset, Panel, SectionHeader, StepperControl,
};
pub use path_picker::{PathMode, PathPickerField, PathStatus, middle_truncate_path};
pub use plot_canvas::{
    PlotCanvas, PlotPainter, PlotPoint, PlotPointerEvent, PlotRect, PlotScrollEvent, PlotTextAlign,
};
pub use progress::{MonoProgress, MonoProgressOrigin, MonoProgressSize};
pub use reveal_actions::RevealActions;
pub use rv_ui_kit::cdk::overlay::{OverlayMotion, has_active_modal, has_active_popup};
pub use rv_ui_kit::icon::{Icon, IconName, IconNameExt, IconNamed, IconSize};
pub use segmented_tabs::{MonoSegmentedTab, MonoSegmentedTabs};
pub use select::{
    MonoSelect, MonoSelectItem, SelectDelegate, SelectEvent, SelectItem, SelectState,
};
pub use selectable_card::SelectableCard;
pub use settings_layout::{
    KeyValueRow, MetricStatCard, MetricStatRow, RadioListCard, RadioListOption, SettingsCard,
    ThemePreviewCard,
};
pub use skeleton::{MonoSkeleton, MonoSkeletonParagraph, MonoSkeletonRow, MonoSkeletonShape};
pub use slider::{
    SliderEvent, SliderState, ThumbAlignment, TrackSlider, TrackSliderTone, TrackSliderValue,
};
pub use spinner::{MonoSpinner, MonoSpinnerSize, ShimmerSpread, ShimmerStyle, ShimmerText};
pub use springboard::{
    ConstraintsResolver, Springboard, SpringboardConfig, SpringboardCopy, SpringboardEvent,
    SpringboardItem, SpringboardRect, SpringboardState, SpringboardTabMeta, TileConstraints,
};
pub use surface_card::{SurfaceCard, SurfaceVariant};
pub use switch::MonoSwitch;
pub use tabs::{
    HorizontalTabStrip, HorizontalTabStripState, NavTab, NavTabs, TabsActivationMode, UnderlineTab,
    UnderlineTabs, strip_tab, strip_tab_overlay_close, strip_tab_roving_stop,
    strip_tab_with_folder, tab_strip, tab_strip_bar,
};
pub use toast::{
    ToastAction, ToastItem, ToastMotion, ToastStack, ToastTone, ToastTransitionStatus, toast_motion,
};
pub use toggle_chip::MonoToggleChip;
pub use tooltip::{MonoTooltipTrigger, build_shell_tooltip, build_shell_tooltip_with_shortcut};
pub use vertical_fader::{VerticalFader, VerticalFaderBank};

/// Initializes `rv-ui-kit` and registers styled-component key bindings.
pub fn init(cx: &mut gpui_kit::App) {
    rv_ui_kit::init(cx);
    data_table::key_value::init(cx);
}
