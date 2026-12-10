//! Fine-grid (`48x32` / `192x128`) modular canvas layout slice, stage, and block palette.
//!
//! Grid geometry, drag/resize/tear-off sessions, and spring motion live in
//! `rv_ui_kit::components::springboard`; this module is the thin host adapter.

pub(crate) mod layout_slice;
mod palette_popover;
mod stage_view;
pub(crate) mod tab_runtime;

pub use layout_slice::CanvasLayoutSlice;
pub(crate) use layout_slice::plugin_min_size_in_map;
pub(crate) use palette_popover::PalettePopoverContent;
pub use stage_view::CanvasStageView;
pub use tab_runtime::TabDiscardPolicy;
