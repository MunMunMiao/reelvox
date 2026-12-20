//! Test window helpers for `gpui-kit` `0.13` async `open_window`.

use gpui_kit::{
    AnyWindowHandle, App, Context, Entity, Pixels, Render, Size, TestAppContext, Window,
    WindowOptions, base::Root,
};

/// Open a synchronous test window wrapped in `gpui_kit::base::Root`, mirroring
/// `gpui-kit`'s own test harness. Accepts non-`'static` closures.
pub fn open_test_window<V: Render>(
    cx: &mut TestAppContext,
    size: Option<Size<Pixels>>,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> (AnyWindowHandle, Entity<V>) {
    cx.update(crate::theme::ensure_shell_root_plugin);
    let mut content = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let view = build(window, cx);
        content = Some(view.clone());
        Root::new(view, window, cx)
    };
    let window = match size {
        Some(size) => cx.open_window(size, build),
        None => cx.add_window(build),
    };
    (window.into(), content.expect("test window ran its builder"))
}

/// Open a test window via the production [`gpui_kit::open_window`] entry point
/// with full [`WindowOptions`], driving the test executor until it resolves.
pub fn open_test_window_with_options<V: Render>(
    cx: &mut TestAppContext,
    options: WindowOptions,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> (AnyWindowHandle, Entity<V>) {
    let task = cx.update(|cx| gpui_kit::open_window(options, cx, build));
    resolve_test_task(cx, task).expect("open test window with options")
}

/// Runs the test executor until parked and returns a completed task's output.
pub fn resolve_test_task<T: 'static>(cx: &mut TestAppContext, task: gpui_kit::Task<T>) -> T {
    cx.run_until_parked();
    ready(task)
}

/// Polls an already-completed [`gpui_kit::Task`] after `run_until_parked`.
pub fn ready<T: 'static>(task: gpui_kit::Task<T>) -> T {
    use std::future::Future as _;
    let mut task = std::pin::pin!(task);
    let output = match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(output) => Some(output),
        std::task::Poll::Pending => None,
    };
    output.expect("the task has not finished; run the executor first")
}
