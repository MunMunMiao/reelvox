//! Layer-2 UI primitives shared by the shell and built-in plugins.

pub mod anchored_popover;
pub mod badges;
pub mod block_settings;
pub mod brand_mark;
pub mod breadcrumb;
pub mod button;
pub mod checkbox;
pub mod clipboard;
pub mod code_card;
pub mod command;
pub mod compact_select;
pub mod confirm_dialog;
pub mod context_popup;
pub mod cover_art;
pub mod disclosure;
pub mod empty_state;
pub mod focus_scope;
pub mod inline_confirm;
pub mod input;
pub mod kbd;
pub mod marquee_text;
pub mod menu;
pub mod menu_row;
pub mod modal_dialog;
pub(crate) mod overlay_layer;
pub mod panel;
pub mod plot_canvas;
pub mod progress;
pub mod reveal_actions;
pub mod segmented_tabs;
pub mod select;
pub mod selectable_card;
pub mod slider;
pub mod springboard;
pub mod surface_card;
pub mod switch;
pub mod tabs;
pub mod toast;
pub mod toggle_chip;

pub use anchored_popover::{AnchoredPopover, PopoverAlign};
pub use badges::{AlertBanner, AlertTone, BadgeVariant, MonoTagChip, StatusBadge};
pub use block_settings::{
    BLOCK_SETTINGS_MAX_H, BLOCK_SETTINGS_W, BlockSettingsCheckItem, BlockSettingsFooterAction,
    BlockSettingsOption, BlockSettingsPopover, BlockSettingsRow, BlockSettingsSection,
    BlockSettingsSegment, BlockSettingsSwatch,
};
pub use brand_mark::BrandMark;
pub use breadcrumb::{Crumb, MonoBreadcrumb};
pub use button::{BuiltButton, MonoButton, MonoButtonSize, MonoButtonVariant};
pub use checkbox::MonoCheckbox;
pub use clipboard::MonoClipboard;
pub use code_card::CodeCard;
pub use command::{MonoCommand, MonoCommandGroup, MonoCommandItem};
pub use compact_select::{compact_select, compact_select_end};
pub use confirm_dialog::ConfirmDialog;
pub use context_popup::ContextPopup;
pub use cover_art::{CoverArt, CoverSize, cover_placeholder};
pub use disclosure::{Disclosure, DisclosureChevron, disclosure_chevron};
pub use empty_state::{EmptyDensity, EmptyState};
pub use inline_confirm::InlineConfirm;
pub use kbd::MonoKbd;
pub use marquee_text::MarqueeText;
pub use menu::{MonoMenu, MonoMenuEntry, MonoSubmenu};
pub use menu_row::{
    MonoMenuRow, MonoPopupMenuItem, ScrollMenuRow, mono_menu_section_label, mono_menu_separator,
    mono_menu_surface, mono_popup_menu_header, move_menu_focus, scroll_menu_row,
};
pub use modal_dialog::{ModalDialog, ModalHeader, drawer_backdrop, drawer_scrim};
pub use overlay_layer::{dismiss_popup_menu_on_modal, has_active_modal, has_active_popup};
pub use panel::{FieldLabel, FieldRow, Panel, SectionHeader};
pub use plot_canvas::{
    PlotCanvas, PlotPainter, PlotPoint, PlotPointerEvent, PlotRect, PlotScrollEvent, PlotTextAlign,
};
pub use reveal_actions::RevealActions;
pub use segmented_tabs::{MonoSegmentedTab, MonoSegmentedTabs};
pub use select::{MonoSelect, MonoSelectItem};
pub use selectable_card::SelectableCard;
pub use slider::TrackSlider;
pub use surface_card::{SurfaceCard, SurfaceVariant};
pub use tabs::{
    HorizontalTabStrip, HorizontalTabStripState, NavTab, NavTabs, strip_tab,
    strip_tab_overlay_close, tab_strip, tab_strip_bar,
};
pub use toast::{
    ToastAction, ToastItem, ToastMotion, ToastStack, ToastTone, ToastTransitionStatus, toast_motion,
};

pub use input::{MonoInput, MonoInputSize, MonoTextarea};
pub use progress::{MonoProgress, MonoProgressSize};
pub use springboard::{
    ConstraintsResolver, Springboard, SpringboardConfig, SpringboardCopy, SpringboardEvent,
    SpringboardItem, SpringboardRect, SpringboardState, SpringboardTabMeta, TileConstraints,
};
pub use switch::MonoSwitch;
pub use toggle_chip::MonoToggleChip;
