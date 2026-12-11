#![forbid(unsafe_code)]
//! GPUI desktop workbench shell.

pub mod actions;
pub mod app;
pub mod canvas;
mod cover;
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

macro_rules! impl_debug_non_exhaustive {
    ($ty:ident $(, $field:ident)* $(,)?) => {
        impl std::fmt::Debug for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                let mut s = f.debug_struct(stringify!($ty));
                $(s.field(stringify!($field), &self.$field);)*
                s.finish_non_exhaustive()
            }
        }
    };
}
pub(crate) use impl_debug_non_exhaustive;

/// Install the optional inspector after `gpui_kit::init` and before opening windows.
pub fn init_devtools(_cx: &mut gpui_kit::App) {
    #[cfg(all(feature = "devtools", not(feature = "gpui-fast")))]
    // Kit already binds ToggleInspector. Both actions toggle the same window inspector.
    gpui_devtools::init_with(gpui_devtools::Config::default().key_binding(None), _cx);
}

#[cfg(test)]
mod tests;
