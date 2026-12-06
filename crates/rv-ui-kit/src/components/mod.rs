//! Layer-2 UI primitives shared by the shell and built-in plugins.

pub mod anchored_popover;
pub mod badges;
pub mod brand_mark;
pub mod breadcrumb;
pub mod button;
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
pub mod menu_row;
pub mod modal_dialog;
pub(crate) mod overlay_layer;
pub mod panel;
pub mod plot_canvas;
pub mod progress;
pub mod segmented_tabs;
pub mod slider;
pub mod switch;
pub mod tabs;
pub mod toast;
pub mod toggle_chip;

pub use anchored_popover::{AnchoredPopover, PopoverAlign};
pub use badges::{AlertBanner, AlertTone, BadgeVariant, MonoTagChip, StatusBadge};
pub use brand_mark::BrandMark;
pub use breadcrumb::{Crumb, MonoBreadcrumb};
pub use button::{MonoButton, MonoButtonSize, MonoButtonVariant};
pub use compact_select::{compact_select, compact_select_end};
pub use confirm_dialog::ConfirmDialog;
pub use context_popup::ContextPopup;
pub use cover_art::{CoverArt, CoverSize, cover_placeholder};
pub use disclosure::{Disclosure, DisclosureChevron, disclosure_chevron};
pub use empty_state::{EmptyDensity, EmptyState};
pub use inline_confirm::InlineConfirm;
pub use kbd::MonoKbd;
pub use menu_row::{
    MonoMenuRow, MonoPopupMenuItem, ScrollMenuRow, mono_menu_section_label, mono_menu_separator,
    mono_menu_surface, mono_popup_menu_header, move_menu_focus, scroll_menu_row,
};
pub use modal_dialog::{ModalDialog, ModalHeader, drawer_backdrop};
pub use overlay_layer::dismiss_popup_menu_on_modal;
pub use panel::{FieldLabel, FieldRow, Panel, SectionHeader};
pub use plot_canvas::{
    PlotCanvas, PlotPainter, PlotPoint, PlotPointerEvent, PlotRect, PlotScrollEvent, PlotTextAlign,
};
pub use segmented_tabs::{MonoSegmentedTab, MonoSegmentedTabs};
pub use slider::TrackSlider;
pub use tabs::{
    HorizontalTabStrip, HorizontalTabStripState, NavTab, NavTabs, strip_tab,
    strip_tab_overlay_close, tab_strip, tab_strip_bar,
};
pub use toast::{ToastAction, ToastItem, ToastStack, ToastTone};

pub use input::{MonoInput, MonoInputSize, MonoTextarea};
pub use progress::{MonoProgress, MonoProgressSize};
pub use switch::MonoSwitch;
pub use toggle_chip::MonoToggleChip;
