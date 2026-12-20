//! Shared chrome, cascading `•••` overflow menu helpers, and real-time tap driver for analyzer plugins.
//!
//! Peak meter, spectrum, oscilloscope, and spectrogram tabs each render a compact single-line
//! readout header paired with a top-right `•••` cascading [`rv_components::MonoMenu`] (zero inline toolbar clutter,
//! zero click-to-drill popovers).

use std::rc::Rc;
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, Context, ElementId, Hsla, IntoElement as _,
    ParentElement as _, Pixels, Render, SharedString, Size, Styled as _, Subscription, WeakEntity,
    Window, div,
};
use rv_app::{AudioTap, AudioTapLease, AudioTapSnapshot, TapPoint};
use rv_components::{MonoPopupMenuItem, MonoSubmenu};
use rv_core::{MeterPaletteChoice, SpectrogramPaletteChoice};
use rv_ui_kit::theme::{MonoTheme, metrics, spectrogram_palette_stops};

use crate::{
    EntryManifest, HostEvent, LaunchPlan, LauncherContribution, PluginCategory, PluginEntry,
    PluginHost, PluginModule, SelectionScope, SimplePluginModule, SurfaceKind, TabVisibility,
    encode_state,
};

/// Size of a compact palette dot inside a cascading menu row.
const SWATCH_DOT_SIZE: gpui_kit::Rems = gpui_kit::rems(0.5);

/// Static descriptor for an autonomous single-entry real-time analyzer plugin.
#[derive(Debug, Clone, Copy)]
pub struct AnalyzerPluginSpec {
    pub id: &'static str,
    pub name_key: &'static str,
    pub icon: IconName,
    pub command_label_key: &'static str,
    pub keywords: &'static [&'static str],
    pub default_span: (u16, u16),
    pub min_size: Size<Pixels>,
}

struct AnalyzerPluginEntry<V, S> {
    manifest: EntryManifest,
    build: fn(SharedString, PluginHost, &mut Context<V>) -> V,
    _state: std::marker::PhantomData<fn() -> S>,
}

impl<V, S> std::fmt::Debug for AnalyzerPluginEntry<V, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnalyzerPluginEntry")
            .field("id", &self.manifest.id)
            .finish_non_exhaustive()
    }
}

impl<V: Render + 'static, S: Default + serde::Serialize + 'static> PluginEntry
    for AnalyzerPluginEntry<V, S>
{
    fn manifest(&self) -> &EntryManifest {
        &self.manifest
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        let build = self.build;
        cx.new(|cx| build(tab_id, host, cx)).into()
    }

    fn plan_default(&self, _host: &PluginHost, _cx: &mut App) -> Option<LaunchPlan> {
        Some(LaunchPlan {
            run_id: "live".to_owned(),
            state: encode_state(&S::default()),
            title: None,
        })
    }
}

/// Builds a [`SimplePluginModule`] for a single-entry real-time analyzer plugin.
pub fn realtime_analyzer_module<V: Render + 'static, S: Default + serde::Serialize + 'static>(
    spec: AnalyzerPluginSpec,
    build: fn(SharedString, PluginHost, &mut Context<V>) -> V,
) -> Rc<dyn PluginModule> {
    SimplePluginModule::new(
        spec.id,
        spec.name_key,
        vec![Rc::new(AnalyzerPluginEntry::<V, S> {
            manifest: EntryManifest {
                id: spec.id,
                module_id: spec.id,
                name_key: spec.name_key,
                icon: spec.icon,
                category: PluginCategory::Analyze,
                selection: SelectionScope::Any,
                launcher: Some(LauncherContribution {
                    run_id: "live",
                    command_label_key: spec.command_label_key,
                    keywords: spec.keywords,
                }),
                surface: SurfaceKind::CanvasBlock {
                    default_span: spec.default_span,
                },
                min_size: spec.min_size,
                menu_items: vec![],
                commands: vec![],
            },
            build,
            _state: std::marker::PhantomData,
        })],
    )
}

/// Renders a miniature multi-stop color strip for palette submenu items.
pub fn palette_stops_strip(stops: impl IntoIterator<Item = Hsla>, cx: &App) -> AnyElement {
    div()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_2)
        .children(stops.into_iter().map(|color| {
            div()
                .size(SWATCH_DOT_SIZE)
                .rounded_full()
                .bg(color)
                .flex_shrink_0()
        }))
        .into_any_element()
}

/// Live 3-stop palette colors derived from the active theme's real-time meter palette.
pub fn meter_palette_stops(choice: MeterPaletteChoice, theme: &MonoTheme) -> [Hsla; 3] {
    let palette = theme.meter_palette(choice);
    [palette.level_low, palette.level_mid, palette.level_warn]
}

/// Live 5-stop heatmap colors sampled from [`rv_core::spectrogram_palette_rgb`].
pub fn spectrogram_palette_colors(
    choice: SpectrogramPaletteChoice,
    light_theme: bool,
) -> [Hsla; 5] {
    spectrogram_palette_stops(choice, light_theme)
}

/// Fluent helper for constructing true 2-level cascading [`rv_components::MonoMenu`] / [`MonoSubmenu`] items
/// bound to a mounted analyzer view entity `V`.
pub struct AnalyzerMenuBuilder<V> {
    locale: rv_core::Locale,
    theme: MonoTheme,
    view: WeakEntity<V>,
}

impl<V> Clone for AnalyzerMenuBuilder<V> {
    fn clone(&self) -> Self {
        Self {
            locale: self.locale,
            theme: self.theme,
            view: self.view.clone(),
        }
    }
}

impl<V> std::fmt::Debug for AnalyzerMenuBuilder<V> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AnalyzerMenuBuilder")
            .field("locale", &self.locale)
            .finish_non_exhaustive()
    }
}

impl<V: 'static> AnalyzerMenuBuilder<V> {
    pub fn new(host: &PluginHost, view: WeakEntity<V>, cx: &App) -> Self {
        Self {
            locale: host.services().locale(cx),
            theme: host.services().theme(cx),
            view,
        }
    }

    pub fn theme(&self) -> MonoTheme {
        self.theme
    }

    pub fn t(&self, key: &str) -> String {
        rv_i18n::t(self.locale, key).to_owned()
    }

    /// Creates a top-level checkable toggle item inside the cascading menu.
    pub fn toggle(
        &self,
        id: impl Into<ElementId>,
        label_key: &str,
        checked: bool,
        on_change: impl Fn(&mut V, bool, &mut Context<V>) + 'static,
    ) -> MonoPopupMenuItem {
        let view = self.view.clone();
        MonoPopupMenuItem::new(id, self.t(label_key), self.theme)
            .checked(checked)
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |this, cx| on_change(this, !checked, cx));
            })
    }

    /// Creates a top-level one-shot action item inside the cascading menu.
    pub fn action_item(
        &self,
        id: impl Into<ElementId>,
        label_key: &str,
        icon: Option<IconName>,
        disabled: bool,
        on_click: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    ) -> MonoPopupMenuItem {
        let view = self.view.clone();
        MonoPopupMenuItem::new(id, self.t(label_key), self.theme)
            .icon(icon)
            .disabled(disabled)
            .on_click(move |_, window, cx| {
                let _ = view.update(cx, |this, cx| on_click(this, window, cx));
            })
    }

    /// Creates a real 2nd-level cascading [`MonoSubmenu`] for choosing one of `choices`.
    pub fn choice_submenu<T: Copy + PartialEq + 'static>(
        &self,
        label_key: &str,
        choices: &[T],
        current: T,
        describe: impl Fn(T) -> (String, String),
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> MonoSubmenu {
        let on_select = Rc::new(on_select);
        let mut submenu = MonoSubmenu::new(self.t(label_key));
        for &value in choices {
            let (opt_id, opt_label) = describe(value);
            let view = self.view.clone();
            let on_select = Rc::clone(&on_select);
            submenu = submenu.item(
                MonoPopupMenuItem::new(opt_id, opt_label, self.theme)
                    .checked(value == current)
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| on_select(this, value, cx));
                    }),
            );
        }
        submenu
    }

    /// Creates a 2nd-level cascading [`MonoSubmenu`] from static `(value, slug, i18n_key)` rows.
    pub fn choice_table_submenu<T: Copy + PartialEq + 'static>(
        &self,
        label_key: &str,
        entries: &[(T, &str, &str)],
        current: T,
        opt_id: impl Fn(&str) -> String,
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> MonoSubmenu {
        let on_select = Rc::new(on_select);
        let mut submenu = MonoSubmenu::new(self.t(label_key));
        for &(value, slug, key) in entries {
            let view = self.view.clone();
            let on_select = Rc::clone(&on_select);
            submenu = submenu.item(
                MonoPopupMenuItem::new(opt_id(slug), self.t(key), self.theme)
                    .checked(value == current)
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| on_select(this, value, cx));
                    }),
            );
        }
        submenu
    }

    /// Creates a 2nd-level cascading [`MonoSubmenu`] whose items show a trailing color-stop swatch.
    pub fn swatched_table_submenu<T: Copy + PartialEq + 'static, const N: usize>(
        &self,
        label_key: &str,
        entries: &[(T, &str, &str)],
        current: T,
        opt_id: impl Fn(&str) -> String,
        stops_for: impl Fn(T) -> [Hsla; N],
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> MonoSubmenu {
        let on_select = Rc::new(on_select);
        let mut submenu = MonoSubmenu::new(self.t(label_key));
        for &(value, slug, key) in entries {
            let view = self.view.clone();
            let on_select = Rc::clone(&on_select);
            let stops = stops_for(value);
            submenu = submenu.item(
                MonoPopupMenuItem::new(opt_id(slug), self.t(key), self.theme)
                    .checked(value == current)
                    .trailing(move |_, cx| palette_stops_strip(stops, cx))
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| on_select(this, value, cx));
                    }),
            );
        }
        submenu
    }
}

/// Ask for the next vsync frame only while the analyzer still has motion to draw.
pub fn schedule_realtime_frame(keep_animating: bool, window: &mut Window) {
    if keep_animating {
        window.request_animation_frame();
    }
}

/// Frames requested after a player event, covering the gap until the audio tap's first block lands.
pub const STARTUP_PUMP_FRAMES: u8 = 8;

/// Bounded startup frame-pump counter shared by real-time analyzer panes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StartupPump(u8);

impl StartupPump {
    pub const fn new() -> Self {
        Self(0)
    }

    pub fn for_player(status: rv_app::PlayerStatus) -> Self {
        let mut pump = Self::new();
        if matches!(
            status,
            rv_app::PlayerStatus::Playing | rv_app::PlayerStatus::Loading
        ) {
            pump.arm();
        }
        pump
    }

    pub fn arm(&mut self) {
        self.0 = STARTUP_PUMP_FRAMES;
    }

    /// Combines analyzer motion with any remaining startup pump frames.
    pub fn step(&mut self, active_motion: bool) -> bool {
        if active_motion {
            self.0 = 0;
            true
        } else if self.0 > 0 {
            self.0 -= 1;
            true
        } else {
            false
        }
    }
}

/// Shared tap-subscription, visibility lease, startup pump, and frame-delta state for real-time
/// audio analyzer panes (`peak-meter`, `spectrum`, `oscilloscope`).
pub struct RealtimeTapDriver {
    tab_id: SharedString,
    tap: AudioTap,
    visible: bool,
    lease: Option<AudioTapLease>,
    pub snapshot: AudioTapSnapshot,
    pub last_seen_seq: Option<u64>,
    pub lanes: Vec<Vec<f32>>,
    last_tick: Instant,
    startup_pump: StartupPump,
}

rv_core::impl_debug_non_exhaustive!(RealtimeTapDriver, tab_id, visible);

impl RealtimeTapDriver {
    pub fn new(tab_id: SharedString, host: &PluginHost, cx: &App) -> Self {
        let tap = host.services().app(cx).transport().audio_tap();
        let visible = host.services().tab_visibility(&tab_id, cx) == TabVisibility::Visible;
        let lease = visible.then(|| tap.subscribe());
        let startup_pump = if visible {
            StartupPump::for_player(host.services().player(cx).status)
        } else {
            StartupPump::new()
        };
        Self {
            tab_id,
            tap,
            visible,
            lease,
            snapshot: AudioTapSnapshot::default(),
            last_seen_seq: None,
            lanes: Vec::new(),
            last_tick: Instant::now(),
            startup_pump,
        }
    }

    /// Subscribes a real-time analyzer view to tab-visibility, tab-close, and playback events.
    pub fn subscribe<V: 'static>(
        host: &PluginHost,
        cx: &mut Context<V>,
        mut driver: impl FnMut(&mut V) -> &mut Self + 'static,
    ) -> Subscription {
        let events = host.services().events(cx);
        let host = host.clone();
        cx.subscribe(&events, move |view: &mut V, _, event, cx| {
            let state = driver(view);
            match event {
                HostEvent::TabVisibilityChanged { tab_id, visibility }
                    if tab_id == &state.tab_id =>
                {
                    state.visible = *visibility == TabVisibility::Visible;
                    state.lease = state.visible.then(|| state.tap.subscribe());
                    state.startup_pump = StartupPump::new();
                    if state.visible {
                        state.startup_pump =
                            StartupPump::for_player(host.services().player(cx).status);
                        state.last_tick = Instant::now();
                        cx.notify();
                    }
                }
                HostEvent::TabClosed { tab_id } if tab_id == &state.tab_id => {
                    state.visible = false;
                    state.lease = None;
                    state.startup_pump = StartupPump::new();
                }
                HostEvent::PlayerChanged(player) if state.visible => {
                    state.last_tick = Instant::now();
                    state.startup_pump = StartupPump::for_player(player.status);
                    cx.notify();
                }
                _ => {}
            }
        })
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn read_snapshot(&mut self, point: TapPoint, max_frames: usize) {
        self.tap
            .read_snapshot(point, max_frames, &mut self.snapshot);
    }

    pub fn take_dt(&mut self) -> f32 {
        let now = Instant::now();
        let dt = now.saturating_duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        dt
    }

    pub fn reset_tick(&mut self) {
        self.last_tick = Instant::now();
    }

    pub fn invalidate_seq(&mut self) {
        self.last_seen_seq = None;
    }

    pub fn step_animation(&mut self, moving: bool) -> bool {
        self.visible && (self.startup_pump.step(self.snapshot.is_signal_active()) || moving)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_pump_counts_down_when_idle_and_disarms_on_motion() {
        let mut pump = StartupPump::new();
        assert!(!pump.step(false), "unarmed idle pump does not animate");

        pump.arm();
        for frame in 0..STARTUP_PUMP_FRAMES {
            assert!(
                pump.step(false),
                "armed pump must keep animating on silent frame {frame}"
            );
        }
        assert!(
            !pump.step(false),
            "pump must settle after STARTUP_PUMP_FRAMES silent frames"
        );

        pump.arm();
        assert!(pump.step(false));
        assert!(pump.step(true), "motion keeps animating");
        assert!(
            !pump.step(false),
            "real motion clears remaining startup pump frames immediately"
        );
    }
}
