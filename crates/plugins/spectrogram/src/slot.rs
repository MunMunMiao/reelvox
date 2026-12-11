//! Per-track analysis slot state and metadata formatting for `SpectrogramView`.

use std::sync::Arc;

use gpui_kit::{App, RenderImage};
use rv_audio::{DecodeCancelToken, SpectrogramData};
use rv_core::TrackRow;
use rv_plugin_api::PluginHost;

use crate::colormap::LaneBuffer;
use crate::render::format_clock;

/// One decoded (or decoding) track inside the tab.
pub(crate) struct TrackSlot {
    pub(crate) track_id: i64,
    pub(crate) title: String,
    pub(crate) row: Option<TrackRow>,
    pub(crate) cancel: DecodeCancelToken,
    pub(crate) data: Option<Arc<SpectrogramData>>,
    pub(crate) is_partial: bool,
    pub(crate) saw_partial: bool,
    pub(crate) target_reveal: f32,
    pub(crate) visual_reveal: f32,
    pub(crate) error: Option<String>,
    pub(crate) textures: Vec<Arc<RenderImage>>,
    pub(crate) lane_buffers: Vec<LaneBuffer>,
}

impl TrackSlot {
    pub(crate) fn new(track_id: i64, title: String) -> Self {
        Self {
            track_id,
            title,
            row: None,
            cancel: DecodeCancelToken::new(),
            data: None,
            is_partial: false,
            saw_partial: false,
            target_reveal: 0.0,
            visual_reveal: 0.0,
            error: None,
            textures: Vec::new(),
            lane_buffers: Vec::new(),
        }
    }

    /// Expected full track duration in seconds: locks to track metadata while streaming
    /// progressively so the timeline spans `0:00 .. total_duration` from the first snapshot,
    /// then settles to exact decoded duration once analysis completes.
    pub(crate) fn expected_duration_sec(&self) -> f64 {
        let decoded = self
            .data
            .as_ref()
            .map_or(0.0, |data| data.stats().duration_secs)
            .max(0.0);
        let row_sec = self
            .row
            .as_ref()
            .map(|row| row.duration_ms as f64 / 1000.0)
            .filter(|value| value.is_finite() && *value > 0.0);
        if self.is_partial {
            row_sec.map_or(decoded, |expected| expected.max(decoded))
        } else {
            decoded
        }
    }

    pub(crate) fn advance_partial_reveal(&mut self) {
        if self.is_partial
            && let Some(data) = &self.data
        {
            let expected = self.expected_duration_sec();
            let raw_cov = if expected > 0.0 {
                (data.stats().duration_secs / expected) as f32
            } else {
                1.0
            }
            .clamp(0.0, 1.0);
            self.target_reveal = self.target_reveal.max(raw_cov);
        }
    }

    pub(crate) fn display_title(&self, host: &PluginHost, cx: &App) -> String {
        if let Some(title) = self
            .row
            .as_ref()
            .and_then(|row| row.title.as_deref())
            .filter(|title| !title.is_empty())
        {
            return title.to_owned();
        }
        if let Some(name) = self
            .row
            .as_ref()
            .and_then(|row| std::path::Path::new(&row.path).file_stem())
            .and_then(|name| name.to_str())
        {
            return name.to_owned();
        }
        if !self.title.is_empty() {
            return self.title.clone();
        }
        host.t("spectrogram.untitled", cx)
    }

    pub(crate) fn specs(&self, show_diagnostics: bool, host: &PluginHost, cx: &App) -> String {
        let Some(row) = &self.row else {
            return String::new();
        };
        let mut parts = Vec::new();
        let mut codec = if row.codec.is_empty() {
            row.container.to_uppercase()
        } else {
            row.codec.to_uppercase()
        };
        if let (Some(depth), Some(rate)) = (row.bit_depth, row.sample_rate) {
            codec = format!("{codec} {depth}/{}", format_khz(rate));
        } else if let Some(rate) = row.sample_rate {
            codec = format!("{codec} {}", format_khz(rate));
        }
        if !codec.is_empty() {
            parts.push(codec);
        }
        if let Some(bitrate) = row.bitrate.filter(|value| *value > 0) {
            parts.push(format!("{}k", bitrate / 1000));
        }
        if show_diagnostics && let Some(data) = &self.data {
            if let Some(cutoff) = data.stats().measured_cutoff_hz {
                parts.push(host.t_args(
                    "spectrogram.header.cutoff",
                    &[("khz", &format!("{:.1}", cutoff / 1000.0))],
                    cx,
                ));
            }
            let clips = data.stats().clipped_samples;
            if clips > 0 {
                parts.push(host.t_args(
                    "spectrogram.header.clips",
                    &[("count", &clips.to_string())],
                    cx,
                ));
            }
        }
        let duration = if self.data.is_some() {
            self.expected_duration_sec()
        } else {
            row.duration_ms as f64 / 1000.0
        };
        if duration > 0.0 {
            parts.push(format_clock(duration));
        }
        parts.join(" · ")
    }
}

fn format_khz(rate: i64) -> String {
    let khz = rate.max(0) as f64 / 1000.0;
    if (khz.fract()).abs() < 0.05 {
        format!("{khz:.0}")
    } else {
        format!("{khz:.1}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_audio::{WindowKind, compute_spectrogram_from_pcm};

    fn sample_row(duration_ms: i64) -> TrackRow {
        TrackRow {
            id: 1,
            title: Some("Sample".into()),
            artist: None,
            album: None,
            album_artist: None,
            codec: "wav".into(),
            container: "wav".into(),
            duration_ms,
            bitrate: None,
            sample_rate: Some(44_100),
            bit_depth: Some(16),
            channels: Some(1),
            genre: None,
            has_cover: false,
            cover_hash: None,
            missing: false,
            scan_error: false,
            year: None,
            track_no: None,
            track_total: None,
            disc_no: None,
            disc_total: None,
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size_bytes: 0,
            mtime: 0,
            added_at: String::new(),
            writable: true,
            path: "/tmp/sample.wav".into(),
        }
    }

    #[test]
    fn expected_duration_locks_to_metadata_while_partial_and_settles_on_completion() {
        let mut slot = TrackSlot::new(1, "Sample".into());
        assert_eq!(slot.expected_duration_sec(), 0.0);

        // Partial 1.0s audio with 4.0s expected track metadata locks to 4.0s.
        let samples = vec![0.0f32; 44_100];
        let partial = Arc::new(compute_spectrogram_from_pcm(
            &samples,
            44_100,
            1,
            2048,
            WindowKind::Hann,
            64,
        ));
        slot.row = Some(sample_row(4_000));
        slot.data = Some(partial);
        slot.is_partial = true;
        assert!((slot.expected_duration_sec() - 4.0).abs() < 1.0e-6);

        // If decoded duration exceeds slightly underestimated metadata, max() prevents truncation.
        slot.row = Some(sample_row(500));
        assert!((slot.expected_duration_sec() - 1.0).abs() < 1.0e-6);

        // Once finalized (!is_partial), exact decoded duration wins.
        slot.row = Some(sample_row(4_000));
        slot.is_partial = false;
        assert!((slot.expected_duration_sec() - 1.0).abs() < 1.0e-6);
    }
}
