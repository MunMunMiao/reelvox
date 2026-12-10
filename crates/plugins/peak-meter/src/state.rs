//! Per-tab configuration for the peak meter.
//!
//! Every field is persisted in the tab record, so two peak-meter tabs can show different
//! palettes, tap points, ranges and channel layouts at the same time.

use rv_audio::TapPoint;
use rv_audio::analysis::{ChannelMode, FalloffSpeed, LatchResetMode, PeakHoldMode};
use rv_core::MeterPaletteChoice;
use serde::{Deserialize, Serialize};

/// How the filled part of each lane is painted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeterBarStyle {
    /// Continuous level bands.
    #[default]
    Smooth,
    /// Discrete LED blocks.
    SegmentedLed,
}

/// Bar direction. `Auto` goes horizontal on wide panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeterOrientation {
    #[default]
    Auto,
    Vertical,
    Horizontal,
}

/// Everything one peak-meter tab remembers.
///
/// Deserialization is deliberately lenient: a corrupted or partial record falls back to the
/// factory defaults instead of leaving the pane unusable. `range_db` is snapped to one of the
/// supported ranges by [`PeakMeterState::sanitized`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "PeakMeterStateWire")]
pub struct PeakMeterState {
    pub palette: MeterPaletteChoice,
    pub tap_point: TapPoint,
    pub bar_style: MeterBarStyle,
    /// Meter range below 0 dBFS: `48`, `60`, `72` or `90`.
    pub range_db: i32,
    pub channel_mode: ChannelMode,
    pub peak_hold: PeakHoldMode,
    pub latch_reset: LatchResetMode,
    pub falloff: FalloffSpeed,
    pub orientation: MeterOrientation,
    pub show_rms: bool,
    pub show_ticks: bool,
}

impl PeakMeterState {
    /// Clamp values that only have a discrete set of valid settings.
    pub fn sanitized(mut self) -> Self {
        self.range_db = sanitize_range_db(self.range_db);
        self
    }
}

impl Default for PeakMeterState {
    fn default() -> Self {
        PeakMeterStateWire::default().into_state()
    }
}

/// Supported meter ranges in dB below 0 dBFS.
const RANGE_CHOICES: [i32; 4] = [48, 60, 72, 90];

fn sanitize_range_db(value: i32) -> i32 {
    let clamped = value.clamp(RANGE_CHOICES[0], RANGE_CHOICES[3]);
    RANGE_CHOICES
        .into_iter()
        .min_by_key(|range| (range - clamped).abs())
        .unwrap_or(60)
}

/// On-disk shape with a lenient default for every field.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PeakMeterStateWire {
    palette: MeterPaletteChoice,
    tap_point: TapPoint,
    bar_style: MeterBarStyle,
    range_db: i32,
    channel_mode: ChannelMode,
    peak_hold: PeakHoldMode,
    latch_reset: LatchResetMode,
    falloff: FalloffSpeed,
    orientation: MeterOrientation,
    show_rms: bool,
    show_ticks: bool,
}

impl Default for PeakMeterStateWire {
    fn default() -> Self {
        Self {
            palette: MeterPaletteChoice::default(),
            tap_point: TapPoint::default(),
            bar_style: MeterBarStyle::default(),
            range_db: 60,
            channel_mode: ChannelMode::default(),
            // `PeakHoldMode` itself defaults to `Off`; the meter prefers a 1.5 s hold.
            peak_hold: PeakHoldMode::Hold1_5s,
            latch_reset: LatchResetMode::default(),
            falloff: FalloffSpeed::default(),
            orientation: MeterOrientation::default(),
            show_rms: true,
            show_ticks: true,
        }
    }
}

impl PeakMeterStateWire {
    fn into_state(self) -> PeakMeterState {
        PeakMeterState {
            palette: self.palette,
            tap_point: self.tap_point,
            bar_style: self.bar_style,
            range_db: self.range_db,
            channel_mode: self.channel_mode,
            peak_hold: self.peak_hold,
            latch_reset: self.latch_reset,
            falloff: self.falloff,
            orientation: self.orientation,
            show_rms: self.show_rms,
            show_ticks: self.show_ticks,
        }
        .sanitized()
    }
}

impl From<PeakMeterStateWire> for PeakMeterState {
    fn from(wire: PeakMeterStateWire) -> Self {
        wire.into_state()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_plugin_api::{decode_state, encode_state};
    use serde_json::json;

    #[test]
    fn corrupted_state_json_falls_back_to_defaults() {
        let decoded: PeakMeterState =
            decode_state(&json!({"palette": "rainbow", "rangeDb": "loud"}));
        assert_eq!(decoded, PeakMeterState::default());
    }

    #[test]
    fn partial_state_json_keeps_defaults_for_missing_fields() {
        let decoded: PeakMeterState = decode_state(&json!({"showRms": false}));
        assert!(!decoded.show_rms);
        assert!(decoded.show_ticks);
        assert_eq!(decoded.palette, MeterPaletteChoice::Monochrome);
        assert_eq!(decoded.peak_hold, PeakHoldMode::Hold1_5s);
    }

    #[test]
    fn reset_matches_default_state() {
        let state = PeakMeterState {
            palette: MeterPaletteChoice::DarkScope,
            range_db: 90,
            show_rms: false,
            ..PeakMeterState::default()
        };
        let restored: PeakMeterState = decode_state(&encode_state(&state));
        assert_eq!(restored, state);

        let reset: PeakMeterState = decode_state(&encode_state(&PeakMeterState::default()));
        assert_eq!(reset, PeakMeterState::default());
    }

    #[test]
    fn range_db_is_sanitized_to_supported_values() {
        let tall = PeakMeterState {
            range_db: 200,
            ..PeakMeterState::default()
        }
        .sanitized();
        assert_eq!(tall.range_db, 90);

        let tiny = PeakMeterState {
            range_db: 4,
            ..PeakMeterState::default()
        }
        .sanitized();
        assert_eq!(tiny.range_db, 48);

        let nearest = PeakMeterState {
            range_db: 70,
            ..PeakMeterState::default()
        }
        .sanitized();
        assert_eq!(nearest.range_db, 72);
    }

    #[test]
    fn default_state_round_trips_camel_case() {
        let value = encode_state(&PeakMeterState::default());
        assert_eq!(value["palette"], json!("monochrome"));
        assert_eq!(value["barStyle"], json!("smooth"));
        assert_eq!(value["orientation"], json!("auto"));
        assert_eq!(value["rangeDb"], json!(60));
        assert_eq!(value["peakHold"], json!("hold1_5s"));
        assert_eq!(value["latchReset"], json!("onTrackChange"));
    }
}
