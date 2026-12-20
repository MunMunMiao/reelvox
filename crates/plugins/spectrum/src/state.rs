//! Per-tab spectrum configuration and its persisted representation.

use rv_audio::TapPoint;
use rv_audio::analysis::{
    ChannelMode, FalloffSpeed, FreqScale, LatchResetMode, SpectrumConfig, SpectrumPeakMode,
    SpectrumSlope, WindowKind,
};
use rv_core::MeterPaletteChoice;
use serde::{Deserialize, Serialize};

/// Valid band counts, smallest to largest.
pub(crate) const BAND_CHOICES: [u16; 4] = [16, 32, 64, 128];

/// Valid FFT sizes.
pub(crate) const FFT_CHOICES: [u16; 3] = [2048, 4096, 8192];

/// Valid display ranges in dB below full scale.
pub(crate) const RANGE_CHOICES: [i32; 4] = [60, 72, 90, 120];

/// How the spectrum bands are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpectrumDisplayMode {
    #[default]
    Bars,
    Curve,
    #[serde(alias = "area", alias = "segmentedLed")]
    FilledArea,
}

/// One spectrum tab's independent configuration, persisted in `TabRecord.state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpectrumState {
    pub palette: MeterPaletteChoice,
    pub tap_point: TapPoint,
    pub display_mode: SpectrumDisplayMode,
    pub band_count: u16,
    pub channel_mode: ChannelMode,
    pub freq_scale: FreqScale,
    pub fft_size: u16,
    pub window_kind: WindowKind,
    pub range_db: i32,
    pub slope: SpectrumSlope,
    pub smoothing: FalloffSpeed,
    pub peak_hold: SpectrumPeakMode,
    pub latch_reset: LatchResetMode,
    pub show_grid: bool,
}

impl Default for SpectrumState {
    fn default() -> Self {
        Self {
            palette: MeterPaletteChoice::Monochrome,
            tap_point: TapPoint::PreFader,
            display_mode: SpectrumDisplayMode::Bars,
            band_count: 64,
            channel_mode: ChannelMode::MonoMix,
            freq_scale: FreqScale::Log,
            fft_size: 2048,
            window_kind: WindowKind::Hann,
            range_db: 90,
            slope: SpectrumSlope::Flat0,
            smoothing: FalloffSpeed::Medium,
            peak_hold: SpectrumPeakMode::Decay,
            latch_reset: LatchResetMode::default(),
            show_grid: true,
        }
    }
}

impl SpectrumState {
    /// Snap hand-edited or outdated values to the nearest supported choice.
    pub fn sanitized(self) -> Self {
        Self {
            band_count: snap_u16(self.band_count, &BAND_CHOICES),
            fft_size: snap_u16(self.fft_size, &FFT_CHOICES),
            range_db: snap_i32(self.range_db, &RANGE_CHOICES),
            ..self
        }
    }

    /// The analyser configuration these settings describe.
    pub fn analyzer_config(&self) -> SpectrumConfig {
        SpectrumConfig {
            fft_size: usize::from(self.fft_size),
            bands: usize::from(self.band_count),
            window: self.window_kind,
            scale: self.freq_scale,
            floor_db: -(self.range_db as f32),
            slope: self.slope,
            smoothing: self.smoothing,
            peak_mode: self.peak_hold,
        }
    }
}

fn snap_u16(value: u16, choices: &[u16]) -> u16 {
    choices
        .iter()
        .copied()
        .min_by_key(|choice| choice.abs_diff(value))
        .unwrap_or(value)
}

fn snap_i32(value: i32, choices: &[i32]) -> i32 {
    choices
        .iter()
        .copied()
        .min_by_key(|choice| (choice - value).abs())
        .unwrap_or(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_plugin_api::decode_state;
    use serde_json::json;

    #[test]
    fn corrupted_state_json_falls_back_to_defaults() {
        let corrupted: SpectrumState = decode_state(&json!({"bandCount": "many"}));
        assert_eq!(corrupted, SpectrumState::default());

        let partial: SpectrumState = decode_state(&json!({"bandCount": 128}));
        assert_eq!(partial.band_count, 128);
        assert_eq!(
            partial,
            SpectrumState {
                band_count: 128,
                ..SpectrumState::default()
            }
        );
    }

    #[test]
    fn band_and_fft_clamping_sanitizes_invalid_numbers() {
        let state = SpectrumState {
            band_count: 100,
            fft_size: 3500,
            range_db: 100,
            ..SpectrumState::default()
        };
        let sanitized = state.sanitized();
        assert_eq!(sanitized.band_count, 128);
        assert_eq!(sanitized.fft_size, 4096);
        assert_eq!(sanitized.range_db, 90);

        let tiny = SpectrumState {
            band_count: 0,
            fft_size: 1,
            range_db: -5,
            ..SpectrumState::default()
        }
        .sanitized();
        assert_eq!(tiny.band_count, 16);
        assert_eq!(tiny.fft_size, 2048);
        assert_eq!(tiny.range_db, 60);
    }

    #[test]
    fn reset_matches_default_state_and_round_trips_camel_case() {
        let encoded = serde_json::to_value(SpectrumState::default()).expect("encode");
        assert_eq!(encoded["bandCount"], 64);
        assert_eq!(encoded["displayMode"], "bars");
        assert_eq!(encoded["latchReset"], "onTrackChange");
        assert_eq!(
            decode_state::<SpectrumState>(&encoded),
            SpectrumState::default()
        );

        let filled: SpectrumState = decode_state(&json!({"displayMode": "filledArea"}));
        assert_eq!(filled.display_mode, SpectrumDisplayMode::FilledArea);
        let legacy: SpectrumState = decode_state(&json!({"displayMode": "segmentedLed"}));
        assert_eq!(legacy.display_mode, SpectrumDisplayMode::FilledArea);
    }
}
