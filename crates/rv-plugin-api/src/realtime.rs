//! Shared chrome for autonomous real-time analyzer plugins.
//!
//! Peak meter, spectrum, oscilloscope, and spectrogram tabs each render a compact readout header
//! paired with a [`BlockSettingsPopover`]. Keeping
//! the header and live palette swatch helpers here guarantees one geometry, accessibility
//! contract, and RTL behaviour across every analyzer pane.

use std::rc::Rc;
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, Context, Div, ElementId, InteractiveElement as _,
    ParentElement as _, Pixels, Render, SharedString, Size, Styled as _, Subscription, WeakEntity,
    Window, div, px,
};
use rv_app::{AudioTap, AudioTapLease, AudioTapSnapshot, TapPoint};
use rv_core::{MeterPaletteChoice, SpectrogramPaletteChoice};
use rv_ui_kit::components::{
    BlockSettingsOption, BlockSettingsPopover, BlockSettingsRow, BlockSettingsSection,
    BlockSettingsSegment, BlockSettingsSwatch,
};
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, spectrogram_palette_stops};

use crate::{
    EntryManifest, HostEvent, LaunchPlan, LauncherContribution, PluginCategory, PluginEntry,
    PluginHost, PluginModule, SelectionScope, SimplePluginModule, SurfaceKind, TabVisibility,
    encode_state,
};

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

/// Compact analyzer header: truncating monospace readout plus an optional badge/toolbar and the
/// `⚙` [`BlockSettingsPopover`] trigger. The readout
/// stays single-line so it clips cleanly instead of reflowing narrow panes.
pub fn analyzer_header(
    id: impl Into<ElementId>,
    readout: impl Into<SharedString>,
    readout_id: impl Into<ElementId>,
    trailing: Option<AnyElement>,
    config_control: AnyElement,
    theme: &MonoTheme,
    cx: &App,
) -> Div {
    let readout = readout.into();
    div().w_full().bg(theme.bg).child(
        div()
            .id(id)
            .test_support()
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_4)
            .h(metrics::CONTROL_H_MD)
            .px(metrics::SPACE_8)
            .border_b(px(1.))
            .border_color(theme.border)
            .child(
                div()
                    .id(readout_id)
                    .test_support()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(mono_font_family(cx))
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .text_start(cx)
                    .test_text(readout.clone())
                    .child(readout),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_shrink_0()
                    .items_center()
                    .gap(metrics::SPACE_4)
                    .when_some(trailing, |this, badge| this.child(badge))
                    .child(config_control),
            ),
    )
}

/// Live 3-stop palette swatch derived from the active theme's real-time meter palette.
pub fn meter_palette_swatch(choice: MeterPaletteChoice, theme: &MonoTheme) -> BlockSettingsSwatch {
    let palette = theme.meter_palette(choice);
    BlockSettingsSwatch::from_stops([palette.level_low, palette.level_mid, palette.level_warn])
}

/// Live 5-stop heatmap swatch sampled from [`rv_core::spectrogram_palette_rgb`].
pub fn spectrogram_palette_swatch(
    choice: SpectrogramPaletteChoice,
    light_theme: bool,
) -> BlockSettingsSwatch {
    BlockSettingsSwatch::from_stops(spectrogram_palette_stops(choice, light_theme))
}

/// Fluent helper for building [`BlockSettingsRow`] entries bound to a view entity.
pub struct SettingsRows<'a, V> {
    host: &'a PluginHost,
    view: WeakEntity<V>,
    cx: &'a App,
}

impl<V> std::fmt::Debug for SettingsRows<'_, V> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SettingsRows")
            .finish_non_exhaustive()
    }
}

impl<'a, V: 'static> SettingsRows<'a, V> {
    pub fn new(host: &'a PluginHost, cx: &'a Context<V>) -> Self {
        Self {
            host,
            view: cx.entity().downgrade(),
            cx,
        }
    }

    pub fn t(&self, key: &str) -> String {
        self.host.t(key, self.cx)
    }

    pub fn section(&self, title_key: &str) -> BlockSettingsSection {
        BlockSettingsSection::titled(self.t(title_key))
    }

    pub fn popover(
        &self,
        ids: (String, String),
        title_keys: (&str, &str),
        open: bool,
        theme: MonoTheme,
        on_open: impl Fn(&mut V, bool, &mut Context<V>) + 'static,
    ) -> BlockSettingsPopover {
        let view = self.view.clone();
        BlockSettingsPopover::new(
            ids.0,
            ids.1,
            self.t(title_keys.0),
            self.t(title_keys.1),
            theme,
        )
        .open(open)
        .back_label(self.t("shell.blockSettings.back"))
        .on_open_change(move |next, _, cx| {
            let _ = view.update(cx, |this, cx| on_open(this, next, cx));
        })
    }

    pub fn action(
        &self,
        handler: impl Fn(&mut V, &mut Context<V>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let view = self.view.clone();
        move |_, cx| {
            let _ = view.update(cx, |this, cx| handler(this, cx));
        }
    }

    pub fn switch(
        &self,
        id: impl Into<ElementId>,
        label_key: &str,
        checked: bool,
        on_change: impl Fn(&mut V, bool, &mut Context<V>) + 'static,
    ) -> BlockSettingsRow {
        let view = self.view.clone();
        BlockSettingsRow::switch(id, self.t(label_key), checked, move |next, _, cx| {
            let _ = view.update(cx, |this, cx| on_change(this, next, cx));
        })
    }

    fn segmented_inner<T: Copy + PartialEq + 'static>(
        &self,
        id: impl Into<ElementId>,
        label_key: &str,
        choices: &[T],
        current: T,
        inline: bool,
        describe: impl Fn(T) -> (String, String),
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> BlockSettingsRow {
        let values: Vec<T> = choices.to_vec();
        let selected_index = values.iter().position(|v| *v == current).unwrap_or(0);
        let segments = values
            .iter()
            .copied()
            .map(|value| {
                let (seg_id, seg_label) = describe(value);
                BlockSettingsSegment::new(seg_id, seg_label)
            })
            .collect();
        let view = self.view.clone();
        let cb = move |ix: usize, _: &mut Window, cx: &mut App| {
            if let Some(&value) = values.get(ix) {
                let _ = view.update(cx, |this, cx| on_select(this, value, cx));
            }
        };
        if inline {
            BlockSettingsRow::segmented_inline(id, self.t(label_key), segments, selected_index, cb)
        } else {
            BlockSettingsRow::segmented(id, self.t(label_key), segments, selected_index, cb)
        }
    }

    pub fn segmented<T: Copy + PartialEq + 'static>(
        &self,
        id: impl Into<ElementId>,
        label_key: &str,
        choices: &[T],
        current: T,
        describe: impl Fn(T) -> (String, String),
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> BlockSettingsRow {
        self.segmented_inner(id, label_key, choices, current, false, describe, on_select)
    }

    pub fn segmented_inline<T: Copy + PartialEq + 'static>(
        &self,
        id: impl Into<ElementId>,
        label_key: &str,
        choices: &[T],
        current: T,
        describe: impl Fn(T) -> (String, String),
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> BlockSettingsRow {
        self.segmented_inner(id, label_key, choices, current, true, describe, on_select)
    }

    pub fn segmented_table<T: Copy + PartialEq + 'static>(
        &self,
        id: impl Into<ElementId>,
        label_key: &str,
        entries: &[(T, &str, &str)],
        current: T,
        opt_id: impl Fn(&str) -> String,
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> BlockSettingsRow {
        let values: Vec<T> = entries.iter().map(|(v, _, _)| *v).collect();
        let selected_index = values.iter().position(|v| *v == current).unwrap_or(0);
        let segments = entries
            .iter()
            .map(|(_, slug, key)| BlockSettingsSegment::new(opt_id(slug), self.t(key)))
            .collect();
        let view = self.view.clone();
        BlockSettingsRow::segmented(
            id,
            self.t(label_key),
            segments,
            selected_index,
            move |ix, _, cx| {
                if let Some(&value) = values.get(ix) {
                    let _ = view.update(cx, |this, cx| on_select(this, value, cx));
                }
            },
        )
    }

    pub fn drill<T: Copy + PartialEq + 'static>(
        &self,
        target: (String, &'static str),
        label_key: &str,
        choices: &[T],
        current: T,
        describe: impl Fn(T) -> (String, String),
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> BlockSettingsRow {
        let on_select = Rc::new(on_select);
        let current_label = describe(current).1;
        let options = choices
            .iter()
            .copied()
            .map(|value| {
                let (opt_id, opt_label) = describe(value);
                let view = self.view.clone();
                let on_select = Rc::clone(&on_select);
                BlockSettingsOption::new(opt_id, opt_label, value == current, move |_, cx| {
                    let _ = view.update(cx, |this, cx| on_select(this, value, cx));
                })
            })
            .collect();
        BlockSettingsRow::drill(
            target.0,
            target.1,
            self.t(label_key),
            current_label,
            None,
            options,
        )
    }

    fn drill_table_inner<T: Copy + PartialEq + 'static>(
        &self,
        target: (String, &'static str),
        label_key: &str,
        entries: &[(T, &str, &str)],
        current: T,
        opt_id: impl Fn(&str) -> String,
        swatch: Option<&dyn Fn(T) -> BlockSettingsSwatch>,
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> BlockSettingsRow {
        let on_select = Rc::new(on_select);
        let current_label = entries
            .iter()
            .find(|(v, _, _)| *v == current)
            .or_else(|| entries.first())
            .map_or_else(String::new, |(_, _, key)| self.t(key));
        let options = entries
            .iter()
            .map(|&(value, slug, key)| {
                let view = self.view.clone();
                let on_select = Rc::clone(&on_select);
                let opt = BlockSettingsOption::new(
                    opt_id(slug),
                    self.t(key),
                    value == current,
                    move |_, cx| {
                        let _ = view.update(cx, |this, cx| on_select(this, value, cx));
                    },
                );
                match swatch {
                    Some(f) => opt.swatch(Some(f(value))),
                    None => opt,
                }
            })
            .collect();
        BlockSettingsRow::drill(
            target.0,
            target.1,
            self.t(label_key),
            current_label,
            swatch.map(|f| f(current)),
            options,
        )
    }

    pub fn drill_table<T: Copy + PartialEq + 'static>(
        &self,
        target: (String, &'static str),
        label_key: &str,
        entries: &[(T, &str, &str)],
        current: T,
        opt_id: impl Fn(&str) -> String,
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> BlockSettingsRow {
        self.drill_table_inner(target, label_key, entries, current, opt_id, None, on_select)
    }

    pub fn drill_swatched<T: Copy + PartialEq + 'static>(
        &self,
        target: (String, &'static str),
        label_key: &str,
        entries: &[(T, &str, &str)],
        current: T,
        opt_id: impl Fn(&str) -> String,
        swatch: impl Fn(T) -> BlockSettingsSwatch,
        on_select: impl Fn(&mut V, T, &mut Context<V>) + 'static,
    ) -> BlockSettingsRow {
        self.drill_table_inner(
            target,
            label_key,
            entries,
            current,
            opt_id,
            Some(&swatch),
            on_select,
        )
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
///
/// When playback starts or switches tracks, `HostEvent::PlayerChanged` can arrive before the
/// audio thread pushes the first block into the tap. Arming the pump keeps requesting animation
/// frames for up to [`STARTUP_PUMP_FRAMES`] vsyncs, disarming immediately once real motion begins.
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
    ///
    /// Returns `true` when the pane should schedule another animation frame.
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

impl std::fmt::Debug for RealtimeTapDriver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RealtimeTapDriver")
            .field("tab_id", &self.tab_id)
            .field("visible", &self.visible)
            .finish_non_exhaustive()
    }
}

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
