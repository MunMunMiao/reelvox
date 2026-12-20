//! Shell chrome: title bar, command palette, caption controls, and toast overlay.

pub(crate) mod client_caption_controls;
mod command_center;
mod status_footer;
pub(crate) mod toast_overlay;
mod top_titlebar;

pub use command_center::CommandCenter;
pub use status_footer::{STATUS_FOOTER_HEIGHT_PX, StatusFooter};
pub(crate) use toast_overlay::ToastOverlay;
pub use top_titlebar::TopTitlebar;
