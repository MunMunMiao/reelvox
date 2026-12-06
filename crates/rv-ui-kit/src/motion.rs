//! Motion accessibility helper respecting the system reduce-motion preference.

use gpui_kit::App;

pub fn should_animate(cx: &App) -> bool {
    !cx.reduce_motion()
}
