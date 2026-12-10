#![forbid(unsafe_code)]
//! `reelvox` desktop process.

use std::sync::Arc;

use futures::StreamExt;
use gpui_kit::{AppContext, WindowAppearance};
use rv_app::{AppService, AppServiceConfig};
use rv_ui::actions;
use rv_ui::app::GpuiShellRuntime;
use rv_ui::shell_bridge::{GpuiDesktopShellHooks, apply_shell_command, resolve_data_dir};
use rv_ui::state::WorkbenchState;
use rv_ui_kit::theme;

fn main() {
    if let Some(code) = rv_app::worker::maybe_run_worker_from_args() {
        std::process::exit(code);
    }
    tracing_subscriber::fmt::try_init().ok();
    let data_dir = resolve_data_dir();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let handle = runtime.handle().clone();
    let (hooks, mut shell_rx) = GpuiDesktopShellHooks::new();
    let hooks = Arc::new(hooks);
    let app = Arc::new(
        AppService::open(AppServiceConfig {
            data_dir: data_dir.clone(),
            shell_hooks: Some(hooks),
            ..AppServiceConfig::new(&data_dir)
        })
        .expect("open reelvox"),
    );
    let app_for_reopen = Arc::clone(&app);
    let desktop = gpui_kit::application().with_assets(rv_ui_kit::assets::ReelvoxAssets);
    desktop.on_reopen(move |cx| {
        let _ = &app_for_reopen;
        rv_ui::app::focus_main_window(cx);
    });
    desktop.run(move |cx| {
        gpui_kit::init(cx);
        rv_ui::init_devtools(cx);
        let app = Arc::clone(&app);
        let system_dark = matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let state = cx.new(|cx| WorkbenchState::new(Arc::clone(&app), handle.clone(), cx));
        state.update(cx, |workbench, cx| {
            workbench.set_native_dialogs_enabled(true);
            workbench.set_auto_quit_on_confirm(true);
            workbench.start_bridges(cx);
            workbench.set_system_dark(system_dark, cx);
        });
        actions::install_workbench(&state, cx);
        actions::register_app_actions(cx);
        actions::bind_global_keys(cx);
        let restore = state.update(cx, |workbench, cx| {
            theme::apply_theme_to_gpui(
                workbench.color_theme(),
                workbench.settings().theme,
                workbench.locale(),
                system_dark,
                workbench.ui_font_size(),
                cx,
            );
            rv_ui::menu::sync_app_menus(workbench, cx);
            workbench.settings().startup.restore_workspace
        });
        let _main = GpuiShellRuntime::open_main(state.clone(), restore, cx);
        rv_ui::app::focus_main_window(cx);
        let state_for_shell = state.clone();
        cx.spawn(async move |cx| {
            while let Some(command) = shell_rx.next().await {
                let state_for_shell = state_for_shell.clone();
                cx.update(|cx| apply_shell_command(command, &state_for_shell, cx));
            }
        })
        .detach();
        let app = Arc::clone(&app);
        let handle = handle.clone();
        let state_for_quit = state.clone();
        cx.on_app_quit(move |cx| {
            // A settings write or a dock change from the last moments may still be pending.
            state_for_quit.update(cx, |workbench, cx| {
                workbench.flush_pending_settings_writes(cx);
            });
            rv_ui::app::close_auxiliary_windows(cx);
            handle.block_on(app.dispose());
            async {}
        })
        .detach();
    });
}
