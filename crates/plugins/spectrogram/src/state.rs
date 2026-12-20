//! Per-tab spectrogram state: persisted configuration and the zoom/pan viewport.
//!
//! All display and analysis knobs live in [`SpectrogramConfig`] and travel with the tab in
//! `TabRecord.state`, so switching a palette or a comparison layout never re-decodes audio.
//! [`ViewportState`] is the runtime-only zoom window; its `image_rect_for_plot` output lets the
//! renderer hand a single full-track GPU texture to `PlotPainter::draw_image` and let the GPU
//! clip the visible slice.

use rv_audio::{
    SpectrogramChannelMode, SpectrogramData, SpectrogramFreqScale, SpectrogramTimeAlign,
    WindowKind, sanitize_spectrogram_fft_size,
};
use rv_components::PlotRect;
use rv_core::SpectrogramPaletteChoice;
use serde::{Deserialize, Serialize};

/// Largest number of tracks one comparison tab holds.
pub const MAX_COMPARE_TRACKS: usize = 6;
/// Discrete dynamic-range spans (dB below 0 dBFS) exposed in the `•••` cascading menu.
pub(crate) const DYNAMIC_RANGE_CHOICES: [i32; 4] = [60, 90, 120, 140];
/// Maximum time-axis magnification.
pub(crate) const MAX_TIME_ZOOM: f32 = 16.0;
/// Maximum frequency-axis magnification.
pub(crate) const MAX_FREQ_ZOOM: f32 = 8.0;

/// How two or more tracks share one plot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CompareLayout {
    /// One full-width row per track (or channel lane), vertically scrolled.
    #[default]
    Stack,
    /// Two-track grid columns; falls back to [`Self::Stack`] on narrow panes.
    SideBySide,
    /// A drag handle reveals track A on the left and track B on the right.
    Wipe,
    /// Diverging `A − B` energy heatmap on one shared grid.
    Diff,
}

/// Everything the `⚙` popover edits; persisted per tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpectrogramConfig {
    pub palette: SpectrogramPaletteChoice,
    /// Lower bound of the colour ramp, in dBFS.
    pub floor_db: i32,
    /// Upper bound of the colour ramp, in dBFS.
    pub ceiling_db: i32,
    pub show_grid: bool,
    pub show_cutoff_guides: bool,
    pub show_diagnostics: bool,
    pub freq_scale: SpectrogramFreqScale,
    pub fft_size: usize,
    pub window: WindowKind,
    pub channel_mode: SpectrogramChannelMode,
    /// Lock the shared vertical axis to 24 kHz instead of the highest Nyquist.
    pub cap_24khz: bool,
    pub compare_layout: CompareLayout,
    pub compare_a: usize,
    pub compare_b: usize,
    pub time_align: SpectrogramTimeAlign,
    /// Follow the active playback cursor on `"spectrogram.live"`.
    pub follow_playhead: bool,
}

impl Default for SpectrogramConfig {
    fn default() -> Self {
        Self {
            palette: SpectrogramPaletteChoice::Spek,
            floor_db: -120,
            ceiling_db: 0,
            show_grid: true,
            show_cutoff_guides: true,
            show_diagnostics: true,
            freq_scale: SpectrogramFreqScale::Linear,
            fft_size: 2048,
            window: WindowKind::Hann,
            channel_mode: SpectrogramChannelMode::Combined,
            cap_24khz: false,
            compare_layout: CompareLayout::Stack,
            compare_a: 0,
            compare_b: 1,
            time_align: SpectrogramTimeAlign::Seconds,
            follow_playhead: true,
        }
    }
}

impl SpectrogramConfig {
    /// Clamps the dB range to sane bounds and snaps the FFT size to the supported set.
    pub(crate) fn sanitized(mut self) -> Self {
        self.floor_db = self.floor_db.clamp(-140, -60);
        self.ceiling_db = self.ceiling_db.clamp(-24, 0);
        if self.ceiling_db <= self.floor_db + 10 {
            self.ceiling_db = (self.floor_db + 10).min(0);
        }
        self.fft_size = sanitize_spectrogram_fft_size(self.fft_size);
        self
    }

    /// `true` when the plot paints dark-on-light (`Mono` palette on a light theme only).
    pub(crate) fn is_light_plot(&self, is_dark_theme: bool, is_diff: bool) -> bool {
        !is_diff && !is_dark_theme && self.palette == SpectrogramPaletteChoice::Mono
    }

    /// Cache key component: only these two knobs force a new STFT pass.
    pub(crate) fn analysis_key(&self) -> (usize, WindowKind) {
        (sanitize_spectrogram_fft_size(self.fft_size), self.window)
    }
}

/// Persisted state of the live playback-following spectrogram tab (`"spectrogram.live"`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LiveSpectrogramState {
    pub config: SpectrogramConfig,
}

/// Persisted state of a track-bound spectrogram inspection or comparison tab (`"spectrogram.track"`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrackSpectrogramState {
    /// Fixed track set for a pinned analysis tab.
    pub track_ids: Vec<i64>,
    pub config: SpectrogramConfig,
}

/// Runtime zoom/pan window over the full-track texture.
///
/// `time_pan` and `freq_pan` are the lower edges of the visible window in `0.0 ..= 1.0`;
/// `freq_pan == 0.0` is the bottom (low frequencies) and `freq_pan == 1.0 - 1.0 / freq_zoom`
/// is the top (high frequencies).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ViewportState {
    pub(crate) time_zoom: f32,
    pub(crate) freq_zoom: f32,
    pub(crate) time_pan: f32,
    pub(crate) freq_pan: f32,
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            time_zoom: 1.0,
            freq_zoom: 1.0,
            time_pan: 0.0,
            freq_pan: 0.0,
        }
    }
}

impl ViewportState {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn is_zoomed(&self) -> bool {
        self.time_zoom > 1.001 || self.freq_zoom > 1.001
    }

    /// Zooms the time axis by `factor`, keeping the data time under `plot_x_norm` fixed.
    pub(crate) fn zoom_time_at(&mut self, plot_x_norm: f32, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let x = sanitize_frac(plot_x_norm);
        let anchor = self.time_pan + x / self.time_zoom.max(1.0);
        let zoom = (self.time_zoom.max(1.0) * factor).clamp(1.0, MAX_TIME_ZOOM);
        self.time_zoom = zoom;
        self.time_pan = clamp_pan(anchor - x / zoom, zoom);
    }

    /// Zooms the frequency axis by `factor`, keeping the data frequency under the cursor fixed.
    pub(crate) fn zoom_freq_at(&mut self, plot_y_from_bottom_norm: f32, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let y = sanitize_frac(plot_y_from_bottom_norm);
        let anchor = self.freq_pan + y / self.freq_zoom.max(1.0);
        let zoom = (self.freq_zoom.max(1.0) * factor).clamp(1.0, MAX_FREQ_ZOOM);
        self.freq_zoom = zoom;
        self.freq_pan = clamp_pan(anchor - y / zoom, zoom);
    }

    /// Pans the viewport opposite to a pointer drag delta (plot-relative fractions).
    pub(crate) fn pan_by(&mut self, dx_plot_frac: f32, dy_from_bottom_plot_frac: f32) {
        let zt = self.time_zoom.max(1.0);
        let zf = self.freq_zoom.max(1.0);
        let dx = if dx_plot_frac.is_finite() {
            dx_plot_frac
        } else {
            0.0
        };
        let dy = if dy_from_bottom_plot_frac.is_finite() {
            dy_from_bottom_plot_frac
        } else {
            0.0
        };
        self.time_pan = clamp_pan(self.time_pan - dx / zt, zt);
        self.freq_pan = clamp_pan(self.freq_pan - dy / zf, zf);
    }

    /// Pans `time_pan` when zoomed so `t_norm` stays inside the visible time window.
    pub(crate) fn follow_time_norm(&mut self, t_norm: f32) -> bool {
        if self.time_zoom <= 1.001 || !t_norm.is_finite() {
            return false;
        }
        let span = (1.0 / self.time_zoom.max(1.0)).clamp(1.0e-6, 1.0);
        let t = t_norm.clamp(0.0, 1.0);
        let (t0, t1) = self.visible_time_norm();
        if t >= t0 && t <= t1 {
            return false;
        }
        let next_pan = clamp_pan(t - span * 0.25, self.time_zoom);
        if (next_pan - self.time_pan).abs() > 1.0e-5 {
            self.time_pan = next_pan;
            true
        } else {
            false
        }
    }

    /// Visible time window as fractions of the full track.
    pub(crate) fn visible_time_norm(&self) -> (f32, f32) {
        let zoom = self.time_zoom.max(1.0);
        let t0 = self.time_pan.clamp(0.0, (1.0 - 1.0 / zoom).max(0.0));
        (t0, (t0 + 1.0 / zoom).min(1.0))
    }

    /// Visible frequency window as fractions from the bottom (low) to the top (high).
    pub(crate) fn visible_freq_norm(&self) -> (f32, f32) {
        let zoom = self.freq_zoom.max(1.0);
        let f0 = self.freq_pan.clamp(0.0, (1.0 - 1.0 / zoom).max(0.0));
        (f0, (f0 + 1.0 / zoom).min(1.0))
    }

    /// Visible time window in seconds of a `total_sec`-long track.
    pub(crate) fn visible_time_range(&self, total_sec: f64) -> (f64, f64) {
        let (t0, t1) = self.visible_time_norm();
        let total = if total_sec.is_finite() && total_sec > 0.0 {
            total_sec
        } else {
            0.0
        };
        (f64::from(t0) * total, f64::from(t1) * total)
    }

    /// Maps a point inside the plot rect to full-track `(t_norm, y_frac_from_bottom)`.
    pub(crate) fn screen_to_norm(
        &self,
        plot_x_norm: f32,
        plot_y_from_bottom_norm: f32,
    ) -> (f32, f32) {
        let (t0, t1) = self.visible_time_norm();
        let (f0, f1) = self.visible_freq_norm();
        let x = sanitize_frac(plot_x_norm);
        let y = sanitize_frac(plot_y_from_bottom_norm);
        (t0 + x * (t1 - t0), f0 + y * (f1 - f0))
    }

    /// Maps full-track `(t_norm, y_frac_from_bottom)` to a point inside the plot rect.
    pub(crate) fn norm_to_screen(&self, t_norm: f32, y_frac_from_bottom: f32) -> (f32, f32) {
        let (t0, t1) = self.visible_time_norm();
        let (f0, f1) = self.visible_freq_norm();
        let tx = (t1 - t0).max(1.0e-6);
        let fy = (f1 - f0).max(1.0e-6);
        ((t_norm - t0) / tx, (y_frac_from_bottom - f0) / fy)
    }

    /// Source rectangle (in plot-local pixels) that paints the visible window of a full texture.
    ///
    /// The texture top (`y = 0`) is the highest frequency and its bottom is the lowest, so a
    /// zoomed-in high-frequency window keeps the texture top aligned with the plot top.
    pub(crate) fn image_rect_for_plot(&self, plot: PlotRect) -> PlotRect {
        let (t0, t1) = self.visible_time_norm();
        let (f0, f1) = self.visible_freq_norm();
        let zoom_t = 1.0 / (t1 - t0).max(1.0e-6);
        let zoom_f = 1.0 / (f1 - f0).max(1.0e-6);
        let full_w = plot.w * zoom_t;
        let full_h = plot.h * zoom_f;
        PlotRect {
            x: plot.x - t0 * full_w,
            y: plot.y - (1.0 - f1) * full_h,
            w: full_w,
            h: full_h,
        }
    }
}

fn sanitize_frac(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn clamp_pan(pan: f32, zoom: f32) -> f32 {
    let max = (1.0 - 1.0 / zoom.max(1.0)).max(0.0);
    if pan.is_finite() {
        pan.clamp(0.0, max)
    } else {
        0.0
    }
}

/// Collapses `SplitChannels` to `Combined` in the single-plot `Wipe` / `Diff` layouts.
///
/// `Left` / `Right` / `Mid` / `Side` stay valid: comparing one channel across two tracks is
/// meaningful, while stacking physical channels inside a wipe would misalign them.
pub(crate) fn effective_channel_mode(
    config: &SpectrogramConfig,
    track_count: usize,
) -> SpectrogramChannelMode {
    if track_count >= 2
        && matches!(
            config.compare_layout,
            CompareLayout::Wipe | CompareLayout::Diff
        )
        && config.channel_mode == SpectrogramChannelMode::SplitChannels
    {
        SpectrogramChannelMode::Combined
    } else {
        config.channel_mode
    }
}

/// Shared vertical-axis ceiling: the highest Nyquist across tracks, optionally capped.
pub(crate) fn common_max_hz(tracks: &[&SpectrogramData], cap_24khz: bool) -> f32 {
    let mut max = 0.0f32;
    for data in tracks {
        let nyquist = data.nyquist_hz();
        if nyquist.is_finite() {
            max = max.max(nyquist);
        }
    }
    let max = if max > 0.0 { max } else { 24_000.0 };
    if cap_24khz { max.min(24_000.0) } else { max }
}

/// Shared horizontal-axis length: the longest track, never negative.
pub(crate) fn common_duration_sec(tracks: &[&SpectrogramData]) -> f64 {
    tracks
        .iter()
        .filter_map(|data| {
            let duration = data.stats().duration_secs;
            (duration.is_finite()).then_some(duration)
        })
        .fold(0.0, f64::max)
        .max(0.0)
}

/// Safe `(A, B)` pair for wipe/diff, clamped to `count` and never equal when two tracks exist.
pub(crate) fn resolve_compare_pair(config: &SpectrogramConfig, count: usize) -> (usize, usize) {
    if count < 2 {
        return (0, 0);
    }
    let last = count - 1;
    let a = config.compare_a.min(last);
    let mut b = config.compare_b.min(last);
    if a == b {
        b = (a + 1) % count;
    }
    (a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_and_tab_state_round_trip() {
        let config = SpectrogramConfig::default();
        assert_eq!(config.palette, SpectrogramPaletteChoice::Spek);
        assert_eq!(config.floor_db, -120);
        assert_eq!(config.ceiling_db, 0);
        assert_eq!(config.fft_size, 2048);
        assert_eq!(config.window, WindowKind::Hann);
        assert_eq!(config.channel_mode, SpectrogramChannelMode::Combined);
        assert_eq!(config.compare_layout, CompareLayout::Stack);
        assert_eq!(config.time_align, SpectrogramTimeAlign::Seconds);
        assert!(config.show_grid && config.show_cutoff_guides && config.show_diagnostics);
        assert!(!config.cap_24khz);
        assert!(config.follow_playhead);

        let live = LiveSpectrogramState { config };
        let live_json = serde_json::to_string(&live).expect("serialize live state");
        assert!(!live_json.contains("\"follow\""));
        assert!(live_json.contains("\"compareLayout\":\"stack\""));
        assert!(live_json.contains("\"floorDb\":-120"));
        assert!(live_json.contains("\"cap24khz\":false"));
        let parsed_live: LiveSpectrogramState =
            serde_json::from_str(&live_json).expect("deserialize live state");
        assert_eq!(parsed_live, live);

        let track = TrackSpectrogramState {
            track_ids: vec![7, 9],
            config,
        };
        let track_json = serde_json::to_string(&track).expect("serialize track state");
        assert!(!track_json.contains("\"follow\""));
        assert!(track_json.contains("\"trackIds\":[7,9]"));
        let parsed_track: TrackSpectrogramState =
            serde_json::from_str(&track_json).expect("deserialize track state");
        assert_eq!(parsed_track, track);

        // Missing fields fall back to defaults (`#[serde(default)]`).
        let parsed: TrackSpectrogramState =
            serde_json::from_str("{\"trackIds\":[4]}").expect("deserialize partial state");
        assert_eq!(parsed.track_ids, vec![4]);
        assert_eq!(parsed.config, SpectrogramConfig::default());
    }

    #[test]
    fn viewport_zoom_pan_and_reset_invariants() {
        let mut viewport = ViewportState::default();
        assert!(!viewport.is_zoomed());
        assert_eq!(viewport.visible_time_norm(), (0.0, 1.0));
        assert_eq!(viewport.visible_freq_norm(), (0.0, 1.0));

        viewport.zoom_time_at(0.5, 2.0);
        assert!((viewport.time_zoom - 2.0).abs() < 1.0e-5);
        assert!((viewport.time_pan - 0.25).abs() < 1.0e-5);
        // The data time under the cursor is unchanged.
        let (anchor, _) = viewport.screen_to_norm(0.5, 0.0);
        assert!((anchor - 0.5).abs() < 1.0e-5);
        // Dragging the content to the right shows earlier data, then clamps at the start.
        viewport.pan_by(1.0, 0.0);
        assert_eq!(viewport.time_pan, 0.0);

        viewport.zoom_freq_at(0.5, 2.0);
        assert!((viewport.freq_zoom - 2.0).abs() < 1.0e-5);
        assert!((viewport.freq_pan - 0.25).abs() < 1.0e-5);
        viewport.zoom_freq_at(0.5, 100.0);
        assert_eq!(viewport.freq_zoom, MAX_FREQ_ZOOM);
        assert!(
            (viewport.freq_pan - (0.5 - 0.5 / MAX_FREQ_ZOOM)).abs() < 1.0e-4,
            "zooming at center 0.5 keeps 0.5 centered; got {}",
            viewport.freq_pan
        );
        viewport.pan_by(0.0, -10.0);
        assert!(
            (viewport.freq_pan - (1.0 - 1.0 / MAX_FREQ_ZOOM)).abs() < 1.0e-4,
            "panning to the top clamps at max freq_pan; got {}",
            viewport.freq_pan
        );
        viewport.zoom_time_at(0.5, 100.0);
        assert_eq!(viewport.time_zoom, MAX_TIME_ZOOM);

        // Screen <-> data round trip.
        let (t_norm, y_frac) = viewport.screen_to_norm(0.3, 0.7);
        let (sx, sy) = viewport.norm_to_screen(t_norm, y_frac);
        assert!((sx - 0.3).abs() < 1.0e-5);
        assert!((sy - 0.7).abs() < 1.0e-5);

        let (start, end) = viewport.visible_time_range(120.0);
        assert!((end - start - 120.0 / MAX_TIME_ZOOM as f64).abs() < 0.5);

        // GPU texture geometry: 1:1 fills the plot exactly.
        let plot = PlotRect {
            x: 10.0,
            y: 20.0,
            w: 100.0,
            h: 50.0,
        };
        assert_eq!(
            ViewportState::default().image_rect_for_plot(plot),
            PlotRect {
                x: 10.0,
                y: 20.0,
                w: 100.0,
                h: 50.0,
            }
        );
        // Zoomed into the top half (12–24 kHz): the texture top stays on the plot top.
        let top_half = ViewportState {
            freq_zoom: 2.0,
            freq_pan: 0.5,
            ..ViewportState::default()
        };
        let rect = top_half.image_rect_for_plot(plot);
        assert!((rect.y - 20.0).abs() < 1.0e-5);
        assert!((rect.h - 100.0).abs() < 1.0e-5);
        // Zoomed into the bottom half (0–12 kHz): the texture shifts up by half its height.
        let bottom_half = ViewportState {
            freq_zoom: 2.0,
            freq_pan: 0.0,
            ..ViewportState::default()
        };
        let rect = bottom_half.image_rect_for_plot(plot);
        assert!((rect.y - (20.0 - 50.0)).abs() < 1.0e-5);
        assert!((rect.h - 100.0).abs() < 1.0e-5);

        viewport.reset();
        assert_eq!(viewport, ViewportState::default());

        // Follow-playhead time auto-pan stays inert at 1x and pans when zoomed past window.
        assert!(!viewport.follow_time_norm(0.8));
        viewport.zoom_time_at(0.0, 4.0);
        assert_eq!(viewport.visible_time_norm(), (0.0, 0.25));
        assert!(!viewport.follow_time_norm(0.20));
        assert!(viewport.follow_time_norm(0.60));
        let (t0, t1) = viewport.visible_time_norm();
        assert!(0.60 >= t0 && 0.60 <= t1);
    }

    #[test]
    fn effective_channel_mode_collapses_split_in_wipe_and_diff_only() {
        let mut config = SpectrogramConfig {
            channel_mode: SpectrogramChannelMode::SplitChannels,
            ..SpectrogramConfig::default()
        };

        config.compare_layout = CompareLayout::Stack;
        assert_eq!(
            effective_channel_mode(&config, 4),
            SpectrogramChannelMode::SplitChannels
        );
        config.compare_layout = CompareLayout::SideBySide;
        assert_eq!(
            effective_channel_mode(&config, 4),
            SpectrogramChannelMode::SplitChannels
        );
        config.compare_layout = CompareLayout::Wipe;
        assert_eq!(
            effective_channel_mode(&config, 4),
            SpectrogramChannelMode::Combined
        );
        config.compare_layout = CompareLayout::Diff;
        assert_eq!(
            effective_channel_mode(&config, 4),
            SpectrogramChannelMode::Combined
        );
        // A collapsible layout with a single track never collapses.
        assert_eq!(
            effective_channel_mode(&config, 1),
            SpectrogramChannelMode::SplitChannels
        );
        // Single-channel selections stay valid in every layout.
        config.channel_mode = SpectrogramChannelMode::Left;
        config.compare_layout = CompareLayout::Diff;
        assert_eq!(
            effective_channel_mode(&config, 4),
            SpectrogramChannelMode::Left
        );
    }

    #[test]
    fn shared_axis_helpers_clamp_and_fall_back() {
        assert_eq!(common_max_hz(&[], true), 24_000.0);
        assert_eq!(common_max_hz(&[], false), 24_000.0);
        assert_eq!(common_duration_sec(&[]), 0.0);

        let default_config = SpectrogramConfig::default();
        assert_eq!(resolve_compare_pair(&default_config, 0), (0, 0));
        assert_eq!(resolve_compare_pair(&default_config, 1), (0, 0));
        assert_eq!(resolve_compare_pair(&default_config, 3), (0, 1));

        let config = SpectrogramConfig {
            compare_a: 99,
            compare_b: 99,
            ..SpectrogramConfig::default()
        };
        let (a, b) = resolve_compare_pair(&config, 3);
        assert_eq!(a, 2);
        assert_eq!(b, 0);
        assert_ne!(a, b);
    }
}
