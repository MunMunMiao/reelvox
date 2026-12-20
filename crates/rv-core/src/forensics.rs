//! Shared audio forensics microscope, Bit-Monitor, and loudness audit contracts.

use serde::{Deserialize, Serialize};

/// Overall authenticity & integrity classification for an audited audio track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForensicsVerdict {
    VerifiedLossless,
    SuspectLossyTranscode,
    SuspectUpsampledHiRes,
    PaddedBitDepth,
    CorruptedStream,
}

impl ForensicsVerdict {
    /// Returns the canonical kebab-case database / wire identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VerifiedLossless => "verified-lossless",
            Self::SuspectLossyTranscode => "suspect-lossy-transcode",
            Self::SuspectUpsampledHiRes => "suspect-upsampled-hires",
            Self::PaddedBitDepth => "padded-bit-depth",
            Self::CorruptedStream => "corrupted-stream",
        }
    }

    /// Parses a canonical kebab-case database / wire identifier.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "verified-lossless" => Some(Self::VerifiedLossless),
            "suspect-lossy-transcode" => Some(Self::SuspectLossyTranscode),
            "suspect-upsampled-hires" => Some(Self::SuspectUpsampledHiRes),
            "padded-bit-depth" => Some(Self::PaddedBitDepth),
            "corrupted-stream" => Some(Self::CorruptedStream),
            _ => None,
        }
    }
}

/// Specific objective evidence codes explaining a [`ForensicsVerdict`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForensicsReasonCode {
    BrickwallCutoff,
    HighBandMdctHoles,
    UltrasonicNoiseUncorrelated,
    LowerBitsZeroPadded,
    Md5Mismatch,
    StreamDecodeError,
    SevereClipping,
    HdcdDetected,
    NaturalAnalogRolloff,
}

/// Full single-pass audio forensics, Bit-Monitor, loudness, and MD5 integrity report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackForensicsReport {
    pub track_id: i64,
    pub file_size: i64,
    pub file_mtime: i64,
    pub verdict: ForensicsVerdict,
    pub confidence_percent: u8,
    pub reasons: Vec<ForensicsReasonCode>,
    pub sample_rate: u32,
    pub channels: u16,
    pub container_bit_depth: Option<u8>,
    pub effective_bit_depth: Option<u8>,
    pub zero_lsb_count: u8,
    pub bit_activity_permille: [u16; 32],
    pub hdcd_packets_detected: u32,
    pub effective_bandwidth_hz: u32,
    pub rolloff_slope_db_per_khz: f32,
    pub mdct_hole_ratio_permille: u16,
    pub ultrasonic_coherence: Option<f32>,
    pub spectrum_curve_db: Vec<f32>,
    pub official_dr: Option<u8>,
    pub integrated_lufs: Option<f32>,
    pub loudness_range_lu: Option<f32>,
    pub sample_peak_dbfs: f32,
    pub true_peak_dbtp: f32,
    pub clipped_samples: u64,
    pub intersample_overs: u64,
    pub expected_md5: Option<String>,
    pub actual_md5: Option<String>,
    pub md5_valid: Option<bool>,
    pub decode_error: Option<String>,
    pub analyzed_at: String,
}

/// Aggregate forensics counts and average Official DR14 for a worklist or full library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorklistForensicsOverview {
    pub analyzed_count: i64,
    pub verified_count: i64,
    pub suspect_transcode_count: i64,
    pub suspect_upsampled_count: i64,
    pub padded_bits_count: i64,
    pub corrupted_count: i64,
    pub average_dr: Option<f64>,
}
