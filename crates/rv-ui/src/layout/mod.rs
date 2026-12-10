//! Shell chrome: title bar, command palette, caption controls, and toast overlay.

pub(crate) mod client_caption_controls;
mod command_center;
pub(crate) mod toast_overlay;
mod top_titlebar;

pub use command_center::CommandCenter;
pub(crate) use toast_overlay::ToastOverlay;
pub use top_titlebar::TopTitlebar;
