//! Host platform, display-server, shortcut-modifier, and motion-preference detection.

use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
use gpui_kit::{App, Modifiers};
use rv_core::{AppCapabilities, SupportedPlatform, current_platform};

/// Runtime platform capabilities used by headless CDK overlays, shortcuts, and motion checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Platform {
    /// Compiled for macOS (`Darwin`).
    pub macos: bool,
    /// Compiled for Windows (`Win32`).
    pub windows: bool,
    /// Compiled for Linux (or non-macOS/non-Windows Unix desktop).
    pub linux: bool,
    /// Running inside a Linux Wayland session (`WAYLAND_DISPLAY` or `XDG_SESSION_TYPE=wayland`).
    pub wayland: bool,
    /// Running inside a Linux X11 session (`DISPLAY` set and not Wayland).
    pub x11: bool,
    /// Whether GPUI Fast's `.beyond_window()` popup surface backend is compiled in.
    pub beyond_window: bool,
}

impl Default for Platform {
    fn default() -> Self {
        Self::current()
    }
}

impl Platform {
    /// Detects the active host platform, Linux Wayland/X11 session, and GPUI backend capabilities.
    pub fn current() -> Self {
        let os = current_platform();
        let wayland = Self::detect_wayland();
        let x11 = matches!(os, SupportedPlatform::Linux)
            && !wayland
            && std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        Self {
            macos: matches!(os, SupportedPlatform::Darwin),
            windows: matches!(os, SupportedPlatform::Win32),
            linux: matches!(os, SupportedPlatform::Linux),
            wayland,
            x11,
            beyond_window: gpui_kit::GPUI_FAST,
        }
    }

    /// Deterministic constructor for cross-platform tests.
    pub const fn for_os(os: SupportedPlatform, wayland: bool, gpui_fast: bool) -> Self {
        let linux = matches!(os, SupportedPlatform::Linux);
        Self {
            macos: matches!(os, SupportedPlatform::Darwin),
            windows: matches!(os, SupportedPlatform::Win32),
            linux,
            wayland: linux && wayland,
            x11: linux && !wayland,
            beyond_window: gpui_fast,
        }
    }

    /// Constructs a [`Platform`] snapshot from [`rv_core::AppCapabilities`].
    pub const fn from_capabilities(caps: &AppCapabilities, wayland: bool, gpui_fast: bool) -> Self {
        Self::for_os(caps.platform, wayland, gpui_fast)
    }

    /// Returns `true` when running inside a Linux Wayland compositor session.
    pub fn detect_wayland() -> bool {
        let wayland_display = std::env::var_os("WAYLAND_DISPLAY");
        let session_type = std::env::var_os("XDG_SESSION_TYPE");
        Self::detect_wayland_from_env(
            cfg!(target_os = "linux"),
            wayland_display.as_deref().and_then(|s| s.to_str()),
            session_type.as_deref().and_then(|s| s.to_str()),
        )
    }

    /// Pure deterministic helper for testing Wayland session detection logic.
    pub fn detect_wayland_from_env(
        is_linux: bool,
        wayland_display: Option<&str>,
        xdg_session_type: Option<&str>,
    ) -> bool {
        if !is_linux {
            return false;
        }
        wayland_display.is_some_and(|v| !v.is_empty())
            || xdg_session_type.is_some_and(|v| v.eq_ignore_ascii_case("wayland"))
    }

    /// Returns `true` on macOS.
    pub const fn is_macos(&self) -> bool {
        self.macos
    }

    /// Returns `true` on Windows.
    pub const fn is_windows(&self) -> bool {
        self.windows
    }

    /// Returns `true` on Linux.
    pub const fn is_linux(&self) -> bool {
        self.linux
    }

    /// Returns `true` when running on Linux under Wayland.
    pub const fn is_wayland(&self) -> bool {
        self.wayland
    }

    /// Returns `true` when running on Linux under X11.
    pub const fn is_x11(&self) -> bool {
        self.x11
    }

    /// Returns the matching [`SupportedPlatform`] enum value.
    pub const fn os(&self) -> SupportedPlatform {
        if self.macos {
            SupportedPlatform::Darwin
        } else if self.windows {
            SupportedPlatform::Win32
        } else {
            SupportedPlatform::Linux
        }
    }

    /// Returns `true` when popups can safely render beyond their parent window frame.
    ///
    /// Requires GPUI Fast (`beyond_window`) and falls back to in-window clamping under Wayland
    /// where client popups do not freely position across screen coordinates.
    pub const fn supports_beyond_window(&self) -> bool {
        self.beyond_window && !self.wayland
    }

    /// Returns `true` when GPUI Fast's beyond-window feature flag is compiled in, regardless of Wayland.
    pub const fn is_gpui_fast(&self) -> bool {
        self.beyond_window
    }

    /// Human-facing primary shortcut modifier glyph/label (`"⌘"` on macOS, `"Ctrl"` elsewhere).
    pub const fn primary_modifier_label(&self) -> &'static str {
        if self.macos { "⌘" } else { "Ctrl" }
    }

    /// Verbose primary shortcut modifier name (`"Cmd"` on macOS, `"Ctrl"` elsewhere).
    pub const fn primary_modifier_name(&self) -> &'static str {
        if self.macos { "Cmd" } else { "Ctrl" }
    }

    /// Secondary modifier label (`"⌥"` on macOS, `"Alt"` elsewhere).
    pub const fn secondary_modifier_label(&self) -> &'static str {
        if self.macos { "⌥" } else { "Alt" }
    }

    /// Returns `true` when the platform's primary shortcut modifier (`Cmd` on macOS, `Ctrl` elsewhere) is pressed.
    pub const fn is_primary_modifier(&self, modifiers: Modifiers) -> bool {
        if self.macos {
            modifiers.platform
        } else {
            modifiers.control
        }
    }

    /// Returns `true` when the application or OS requests reduced motion.
    pub fn prefers_reduced_motion(cx: &App) -> bool {
        cx.reduce_motion()
    }

    /// Updates the GPUI reduced-motion preference through `gpui_kit::base`.
    pub fn set_reduced_motion(preference: ReduceMotionPreference, cx: &mut App) {
        set_reduce_motion_preference(preference, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[test]
    fn platform_flags_wayland_beyond_window_and_modifier_labels() {
        let mac = Platform::for_os(SupportedPlatform::Darwin, false, true);
        assert!(mac.is_macos());
        assert!(!mac.is_windows());
        assert!(!mac.is_linux());
        assert!(!mac.is_wayland());
        assert!(mac.supports_beyond_window());
        assert_eq!(mac.primary_modifier_label(), "⌘");
        assert_eq!(mac.primary_modifier_name(), "Cmd");
        assert_eq!(mac.secondary_modifier_label(), "⌥");
        assert_eq!(mac.os(), SupportedPlatform::Darwin);

        let mod_platform = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        assert!(mac.is_primary_modifier(mod_platform));

        let win = Platform::for_os(SupportedPlatform::Win32, true, true);
        assert!(win.is_windows());
        assert!(!win.is_wayland());
        assert!(win.supports_beyond_window());
        assert_eq!(win.primary_modifier_label(), "Ctrl");
        assert_eq!(win.primary_modifier_name(), "Ctrl");
        assert_eq!(win.secondary_modifier_label(), "Alt");

        let mod_ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert!(win.is_primary_modifier(mod_ctrl));
        assert!(!win.is_primary_modifier(mod_platform));

        let linux_wayland = Platform::for_os(SupportedPlatform::Linux, true, true);
        assert!(linux_wayland.is_linux());
        assert!(linux_wayland.is_wayland());
        assert!(!linux_wayland.is_x11());
        assert!(linux_wayland.is_gpui_fast());
        assert!(!linux_wayland.supports_beyond_window());

        let linux_x11_pre = Platform::for_os(SupportedPlatform::Linux, false, false);
        assert!(linux_x11_pre.is_x11());
        assert!(!linux_x11_pre.supports_beyond_window());

        assert!(Platform::detect_wayland_from_env(
            true,
            Some("wayland-0"),
            None
        ));
        assert!(Platform::detect_wayland_from_env(
            true,
            None,
            Some("Wayland")
        ));
        assert!(!Platform::detect_wayland_from_env(
            true,
            Some(""),
            Some("x11")
        ));
        assert!(!Platform::detect_wayland_from_env(
            false,
            Some("wayland-0"),
            Some("wayland")
        ));

        let from_caps =
            Platform::from_capabilities(&AppCapabilities::mock_linux_wayland_minimal(), true, true);
        assert!(from_caps.is_linux());
        assert!(from_caps.is_wayland());
        assert!(!from_caps.supports_beyond_window());
    }

    #[gpui_kit::test]
    fn prefers_reduced_motion_reflects_gpui_state(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            assert!(!Platform::prefers_reduced_motion(cx));

            Platform::set_reduced_motion(ReduceMotionPreference::Reduce, cx);
            assert!(Platform::prefers_reduced_motion(cx));

            Platform::set_reduced_motion(ReduceMotionPreference::Allow, cx);
            assert!(!Platform::prefers_reduced_motion(cx));

            cx.set_reduce_motion(true);
            assert!(Platform::prefers_reduced_motion(cx));
        });
    }
}
