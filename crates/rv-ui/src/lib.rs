#![forbid(unsafe_code)]
//! GPUI desktop workbench shell.

pub mod actions;
pub mod app;
pub mod canvas;
mod cover;
#[cfg(all(feature = "devtools", feature = "gpui-fast"))]
mod devtools;
pub mod dialogs;
pub mod layout;
pub mod menu;
mod plugins;
pub mod settings;
pub mod shell_bridge;
pub mod state;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod tool_window;
#[cfg(any(test, feature = "test-support"))]
pub mod ui_tree_audit;
pub mod welcome;

pub use app::{AppRootView, GpuiShellRuntime};
pub use state::WorkbenchState;

/// Crate name marker so the workspace member links its dependencies.
pub const CRATE_NAME: &str = "rv-ui";

pub(crate) use rv_core::impl_debug_non_exhaustive;

/// Install the optional inspector after `theme::init` and before opening windows.
pub fn init_devtools(cx: &mut gpui_kit::App) {
    #[cfg(all(feature = "devtools", feature = "gpui-fast"))]
    {
        use gpui_devtools as _;
        devtools::init(cx);
    }
    #[cfg(all(feature = "devtools", not(feature = "gpui-fast")))]
    gpui_devtools::init_with(gpui_devtools::Config::default().key_binding(None), cx);
    #[cfg(not(feature = "devtools"))]
    let _ = cx;
}

#[cfg(test)]
mod tests;
