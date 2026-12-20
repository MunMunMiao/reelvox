//! Shared 64-bit ordered dynamic DSP chain, 10 built-in processor contracts,
//! 8 built-in EQ preset curves, 5 resampler interpolation algorithms, and preset lifecycle.

use serde::{Deserialize, Deserializer, Serialize};

/// Maximum number of parametric EQ bands supported in a single [`ParametricEqConfig`].
pub const MAX_PEQ_BANDS: usize = 24;

/// Maximum number of frames permitted in a FIR convolver impulse response.
pub const MAX_CONVOLVER_IR_FRAMES: usize = 524_288;

/// Standard ISO 10-band graphic EQ center frequencies in Hz (`31.5 Hz .. 16 kHz`).
pub const GRAPHIC_EQ_10_FREQS_HZ: [f64; 10] = [
    31.5, 63.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0,
];

/// Standard ISO 1/3-octave 31-band graphic EQ center frequencies in Hz (`20 Hz .. 20 kHz`).
pub const GRAPHIC_EQ_31_FREQS_HZ: [f64; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1_000.0, 1_250.0, 1_600.0, 2_000.0, 2_500.0, 3_150.0, 4_000.0, 5_000.0,
    6_300.0, 8_000.0, 10_000.0, 12_500.0, 16_000.0, 20_000.0,
];

/// Sinc / FFT resampler digital filter phase response (`LinearPhase / MinimumPhase / GentleRollOff`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResamplerPhaseMode {
    #[default]
    LinearPhase,
    MinimumPhase,
    GentleRollOff,
}

/// Five built-in resampler interpolation algorithms (`#04 重采样 / 升频器`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResamplerAlgorithm {
    /// ① `FFT 频域精确插值` (default, `rubato::Fft<f64>`).
    #[default]
    FftExact,
    /// ② `多相 Sinc 超高精度 (512-tap VHQ)`.
    Sinc512Vhq,
    /// ③ `多相 Sinc 均衡高保真 (256-tap HQ)`.
    Sinc256Hq,
    /// ④ `紧凑瞬态 Sinc (96-tap 低预振铃)`.
    Sinc96Fast,
    /// ⑤ `复古无滤波阶梯保持 (NOS / ZOH)`.
    NosZoh,
}

impl ResamplerAlgorithm {
    pub const ALL: [Self; 5] = [
        Self::FftExact,
        Self::Sinc512Vhq,
        Self::Sinc256Hq,
        Self::Sinc96Fast,
        Self::NosZoh,
    ];
}

/// Target sample-rate policy for `#04 重采样 / 升频器`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum ResamplerRateTarget {
    #[default]
    Integer2x,
    Integer4x,
    MaxHardwareInteger,
    #[serde(rename_all = "camelCase")]
    Fixed {
        sample_rate_hz: u32,
    },
}

/// Eight built-in acoustic EQ preset curves shared by `#01 参量均衡器` and `#02 图形均衡器`
/// (plus `Custom` when any band is manually adjusted; zero external AutoEQ import).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EqCurvePreset {
    /// `平直` (0 dB flat — default).
    #[default]
    Flat,
    /// `古典交响`
    Classical,
    /// `人声近场`
    VocalNearfield,
    /// `爵士与原声`
    JazzAcoustic,
    /// `摇滚与动态`
    RockDynamic,
    /// `低频增强`
    BassBoost,
    /// `高音柔化`
    TrebleSmooth,
    /// `录音室监听`
    StudioMonitor,
    /// `自定义` (automatically selected when a band is manually edited).
    Custom,
}

impl EqCurvePreset {
    /// The 8 selectable built-in presets shown in the EQ curve dropdown menu.
    pub const BUILTIN: [Self; 8] = [
        Self::Flat,
        Self::Classical,
        Self::VocalNearfield,
        Self::JazzAcoustic,
        Self::RockDynamic,
        Self::BassBoost,
        Self::TrebleSmooth,
        Self::StudioMonitor,
    ];

    /// Canonical 10-band ISO gains in dB (`31.5 Hz .. 16 kHz`) for this preset curve.
    pub const fn gains_10_db(self) -> [f64; 10] {
        match self {
            Self::Flat | Self::Custom => [0.0; 10],
            Self::Classical => [2.5, 2.0, 1.0, 0.0, -0.8, -0.5, 0.5, 1.8, 2.6, 3.0],
            Self::VocalNearfield => [-2.0, -1.5, -0.5, 1.2, 2.8, 3.4, 2.6, 1.0, 0.0, -0.8],
            Self::JazzAcoustic => [2.2, 1.8, 1.2, 0.5, -0.6, -0.4, 0.8, 1.6, 2.2, 2.0],
            Self::RockDynamic => [4.2, 3.5, 1.8, -0.8, -1.6, -0.5, 1.8, 3.2, 3.8, 3.6],
            Self::BassBoost => [5.2, 4.4, 3.0, 1.4, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0],
            Self::TrebleSmooth => [0.0, 0.0, 0.0, 0.0, 0.0, -0.6, -1.6, -2.8, -3.6, -4.2],
            Self::StudioMonitor => [0.6, 0.4, 0.0, -0.4, 0.0, 0.4, 0.8, 0.6, 0.2, 0.0],
        }
    }

    /// Interpolates the 10-band curve onto the 31-band ISO 1/3-octave centers.
    pub fn gains_31_db(self) -> Vec<f64> {
        let g10 = self.gains_10_db();
        if matches!(self, Self::Flat | Self::Custom) {
            return vec![0.0; 31];
        }
        GRAPHIC_EQ_31_FREQS_HZ
            .iter()
            .map(|&f| {
                if f <= GRAPHIC_EQ_10_FREQS_HZ[0] {
                    return g10[0];
                }
                if f >= GRAPHIC_EQ_10_FREQS_HZ[9] {
                    return g10[9];
                }
                for i in 0..9 {
                    let f0 = GRAPHIC_EQ_10_FREQS_HZ[i];
                    let f1 = GRAPHIC_EQ_10_FREQS_HZ[i + 1];
                    if f >= f0 && f <= f1 {
                        let t = (f.ln() - f0.ln()) / (f1.ln() - f0.ln());
                        return ((g10[i] + (g10[i + 1] - g10[i]) * t) * 10.0).round() / 10.0;
                    }
                }
                0.0
            })
            .collect()
    }

    /// Builds a 10-band [`PeqBandConfig`] set initialized to this curve.
    pub fn to_peq_bands(self) -> Vec<PeqBandConfig> {
        let gains = self.gains_10_db();
        GRAPHIC_EQ_10_FREQS_HZ
            .iter()
            .enumerate()
            .map(|(idx, &freq_hz)| PeqBandConfig {
                enabled: true,
                kind: if idx == 0 {
                    PeqFilterKind::LowShelf
                } else if idx == 9 {
                    PeqFilterKind::HighShelf
                } else {
                    PeqFilterKind::Peaking
                },
                freq_hz,
                gain_db: gains[idx],
                q: if idx == 0 || idx == 9 { 0.707 } else { 1.414 },
                channel: PeqChannelTarget::StereoLinked,
            })
            .collect()
    }
}

/// RBJ biquad filter family supported by `#01 参量均衡器`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PeqFilterKind {
    #[default]
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    Notch,
    BandPass,
    AllPass,
}

/// Channel routing target for an individual PEQ band.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PeqChannelTarget {
    #[default]
    StereoLinked,
    LeftOnly,
    RightOnly,
}

/// Configuration for a single parametric EQ band.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PeqBandConfig {
    pub enabled: bool,
    pub kind: PeqFilterKind,
    pub freq_hz: f64,
    pub gain_db: f64,
    pub q: f64,
    pub channel: PeqChannelTarget,
}

impl Default for PeqBandConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            kind: PeqFilterKind::Peaking,
            freq_hz: 1_000.0,
            gain_db: 0.0,
            q: 1.414,
            channel: PeqChannelTarget::StereoLinked,
        }
    }
}

pub fn is_non_identity_peq_band(band: &PeqBandConfig) -> bool {
    if !band.enabled {
        return false;
    }
    match band.kind {
        PeqFilterKind::Peaking | PeqFilterKind::LowShelf | PeqFilterKind::HighShelf => {
            band.gain_db.abs() > 1e-5
        }
        PeqFilterKind::LowPass
        | PeqFilterKind::HighPass
        | PeqFilterKind::Notch
        | PeqFilterKind::BandPass
        | PeqFilterKind::AllPass => true,
    }
}

/// `#01 参量均衡器` configuration (up to 24 bands + 8 built-in EQ preset curves).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ParametricEqConfig {
    pub curve: EqCurvePreset,
    pub auto_preamp: bool,
    pub preamp_db: f64,
    pub bands: Vec<PeqBandConfig>,
}

impl Default for ParametricEqConfig {
    fn default() -> Self {
        Self {
            curve: EqCurvePreset::Flat,
            auto_preamp: true,
            preamp_db: 0.0,
            bands: EqCurvePreset::Flat.to_peq_bands(),
        }
    }
}

/// Band density for `#02 图形均衡器` (`10 段` or `31 段`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GraphicEqBandCount {
    #[default]
    Bands10,
    Bands31,
}

/// `#02 图形均衡器` configuration (`10 / 31` ISO constant-Q bands + 8 built-in EQ preset curves).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GraphicEqConfig {
    pub band_count: GraphicEqBandCount,
    pub curve: EqCurvePreset,
    pub preamp_db: f64,
    pub gains_10_db: [f64; 10],
    pub gains_31_db: Vec<f64>,
}

impl Default for GraphicEqConfig {
    fn default() -> Self {
        Self {
            band_count: GraphicEqBandCount::Bands10,
            curve: EqCurvePreset::Flat,
            preamp_db: 0.0,
            gains_10_db: [0.0; 10],
            gains_31_db: vec![0.0; 31],
        }
    }
}

/// `#03 空间卷积器` uniformly partitioned FFT FIR convolver configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConvolverConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ir_path: Option<String>,
    pub mix_percent: u8,
    pub auto_normalize: bool,
    pub gain_trim_db: f64,
}

const fn default_true() -> bool {
    true
}

impl Default for ConvolverConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            ir_path: None,
            mix_percent: 100,
            auto_normalize: true,
            gain_trim_db: 0.0,
        }
    }
}

/// `#04 重采样 / 升频器` configuration (5 algorithms + target sample rate + phase response).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ResamplerDspConfig {
    pub algorithm: ResamplerAlgorithm,
    pub target: ResamplerRateTarget,
    pub phase: ResamplerPhaseMode,
}

/// Bauer stereophonic-to-binaural (`bs2b`) headphone crossfeed mode (`#05 耳机交叉馈送`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CrossfeedPreset {
    Off,
    #[default]
    DefaultBs2b,
    ChuMoy,
    JanMeier,
    #[serde(rename_all = "camelCase")]
    Custom {
        cutoff_hz: u16,
        feed_tenths_db: u8,
    },
}

/// `#05 耳机交叉馈送` configuration (`300..=2000 Hz`, `1.0..=15.0 dB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CrossfeedDspConfig {
    pub preset: CrossfeedPreset,
    pub cutoff_hz: u16,
    pub feed_tenths_db: u8,
}

impl Default for CrossfeedDspConfig {
    fn default() -> Self {
        Self {
            preset: CrossfeedPreset::DefaultBs2b,
            cutoff_hz: 700,
            feed_tenths_db: 45,
        }
    }
}

impl CrossfeedDspConfig {
    pub const fn effective_preset(&self) -> CrossfeedPreset {
        match self.preset {
            CrossfeedPreset::Custom { .. } => CrossfeedPreset::Custom {
                cutoff_hz: self.cutoff_hz,
                feed_tenths_db: self.feed_tenths_db,
            },
            other => other,
        }
    }
}

/// Loudness normalization target mode (`#06 响度归一化`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LoudnessNormMode {
    Off,
    Track,
    Album,
    #[serde(rename_all = "camelCase")]
    EbuR128Target {
        target_lufs_tenths: i16,
    },
}

impl Default for LoudnessNormMode {
    fn default() -> Self {
        Self::default_ebu_r128()
    }
}

impl LoudnessNormMode {
    /// Default EBU R128 loudness target (`-18.0 LUFS`).
    pub const fn default_ebu_r128() -> Self {
        Self::EbuR128Target {
            target_lufs_tenths: -180,
        }
    }
}

/// `#06 响度归一化` configuration (`单曲增益 / 专辑增益 / EBU R128` + fallback gain + anti-clipping).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LoudnessDspConfig {
    pub mode: LoudnessNormMode,
    /// Target LUFS in tenths (`-240 ..= -140`, i.e. `-24.0 ..= -14.0 LUFS`).
    pub target_lufs_tenths: i16,
    pub fallback_gain_db: f64,
    pub prevent_clipping: bool,
}

impl Default for LoudnessDspConfig {
    fn default() -> Self {
        Self {
            mode: LoudnessNormMode::default_ebu_r128(),
            target_lufs_tenths: -180,
            fallback_gain_db: 0.0,
            prevent_clipping: true,
        }
    }
}

/// `#07 增益与真峰值限制器` configuration (`input_gain_db`, `-6.0..=-0.1 dBTP` ceiling, `4x` true-peak oversampling).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GainLimiterConfig {
    pub input_gain_db: f64,
    pub ceiling_dbtp: f64,
    pub oversample_4x: bool,
}

impl Default for GainLimiterConfig {
    fn default() -> Self {
        Self {
            input_gain_db: 0.0,
            ceiling_dbtp: -1.0,
            oversample_4x: true,
        }
    }
}

/// Preset mode for `#08 动态范围压缩器`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompressorPreset {
    Custom,
    #[default]
    LateNight,
    SymphonicSmooth,
}

/// `#08 动态范围压缩器` configuration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DynamicCompressorConfig {
    pub preset: CompressorPreset,
    pub threshold_db: f64,
    pub ratio: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    pub makeup_gain_db: f64,
}

impl Default for DynamicCompressorConfig {
    fn default() -> Self {
        Self {
            preset: CompressorPreset::LateNight,
            threshold_db: -20.0,
            ratio: 3.0,
            attack_ms: 12.0,
            release_ms: 150.0,
            makeup_gain_db: 3.0,
        }
    }
}

/// `#09 立体声与声道矩阵` configuration (`平衡 / M-S 宽度 0%..150% / L-R 互换 / 单声道 / L·R 独立 180° 反相`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StereoMatrixConfig {
    /// `-100 (Full L) ..= +100 (Full R)`.
    pub balance_percent: i8,
    /// `0% (Mono) ..= 150% (Wide M/S)`, default `100%`.
    pub width_percent: u16,
    pub swap_lr: bool,
    pub mono_fold: bool,
    pub invert_left: bool,
    pub invert_right: bool,
}

impl Default for StereoMatrixConfig {
    fn default() -> Self {
        Self {
            balance_percent: 0,
            width_percent: 100,
            swap_lr: false,
            mono_fold: false,
            invert_left: false,
            invert_right: false,
        }
    }
}

/// `#10 变速与变调` configuration (`0.50x..=2.00x` tempo, `-12..=+12` semitones, `-50..=+50` cents, vinyl link).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PitchTempoConfig {
    pub speed_factor: f64,
    pub pitch_semitones: i8,
    pub fine_cents: i8,
    pub vinyl_linked: bool,
}

impl Default for PitchTempoConfig {
    fn default() -> Self {
        Self {
            speed_factor: 1.0,
            pitch_semitones: 0,
            fine_cents: 0,
            vinyl_linked: false,
        }
    }
}

/// Discriminant of the 10 built-in DSP processors in the `添加` catalog (`Page 04 · 07, 08`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DspProcessorKind {
    ParametricEq,
    GraphicEq,
    FirConvolver,
    Resampler,
    Crossfeed,
    Loudness,
    GainLimiter,
    DynamicCompressor,
    StereoMatrix,
    PitchTempo,
}

impl DspProcessorKind {
    pub const ALL: [Self; 10] = [
        Self::ParametricEq,
        Self::GraphicEq,
        Self::FirConvolver,
        Self::Resampler,
        Self::Crossfeed,
        Self::Loudness,
        Self::GainLimiter,
        Self::DynamicCompressor,
        Self::StereoMatrix,
        Self::PitchTempo,
    ];
}

/// Typed parameter payload for one node in the ordered dynamic DSP chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum DspProcessorConfig {
    ParametricEq(ParametricEqConfig),
    GraphicEq(GraphicEqConfig),
    FirConvolver(ConvolverConfig),
    Resampler(ResamplerDspConfig),
    Crossfeed(CrossfeedDspConfig),
    Loudness(LoudnessDspConfig),
    GainLimiter(GainLimiterConfig),
    DynamicCompressor(DynamicCompressorConfig),
    StereoMatrix(StereoMatrixConfig),
    PitchTempo(PitchTempoConfig),
}

impl DspProcessorConfig {
    pub fn default_for_kind(kind: DspProcessorKind) -> Self {
        match kind {
            DspProcessorKind::ParametricEq => Self::ParametricEq(ParametricEqConfig::default()),
            DspProcessorKind::GraphicEq => Self::GraphicEq(GraphicEqConfig::default()),
            DspProcessorKind::FirConvolver => Self::FirConvolver(ConvolverConfig::default()),
            DspProcessorKind::Resampler => Self::Resampler(ResamplerDspConfig::default()),
            DspProcessorKind::Crossfeed => Self::Crossfeed(CrossfeedDspConfig::default()),
            DspProcessorKind::Loudness => Self::Loudness(LoudnessDspConfig::default()),
            DspProcessorKind::GainLimiter => Self::GainLimiter(GainLimiterConfig::default()),
            DspProcessorKind::DynamicCompressor => {
                Self::DynamicCompressor(DynamicCompressorConfig::default())
            }
            DspProcessorKind::StereoMatrix => Self::StereoMatrix(StereoMatrixConfig::default()),
            DspProcessorKind::PitchTempo => Self::PitchTempo(PitchTempoConfig::default()),
        }
    }

    pub const fn kind(&self) -> DspProcessorKind {
        match self {
            Self::ParametricEq(_) => DspProcessorKind::ParametricEq,
            Self::GraphicEq(_) => DspProcessorKind::GraphicEq,
            Self::FirConvolver(_) => DspProcessorKind::FirConvolver,
            Self::Resampler(_) => DspProcessorKind::Resampler,
            Self::Crossfeed(_) => DspProcessorKind::Crossfeed,
            Self::Loudness(_) => DspProcessorKind::Loudness,
            Self::GainLimiter(_) => DspProcessorKind::GainLimiter,
            Self::DynamicCompressor(_) => DspProcessorKind::DynamicCompressor,
            Self::StereoMatrix(_) => DspProcessorKind::StereoMatrix,
            Self::PitchTempo(_) => DspProcessorKind::PitchTempo,
        }
    }

    /// Concise runtime parameter summary shown in the `24px` bottom `信号链` strip and `信号链` popover.
    pub fn short_summary(&self) -> String {
        match self {
            Self::ParametricEq(cfg) => {
                let count = cfg
                    .bands
                    .iter()
                    .take(MAX_PEQ_BANDS)
                    .filter(|b| b.enabled)
                    .count();
                format!("{count} 段参量均衡")
            }
            Self::GraphicEq(cfg) => match cfg.band_count {
                GraphicEqBandCount::Bands10 => "10 段图形均衡".to_owned(),
                GraphicEqBandCount::Bands31 => "31 段图形均衡".to_owned(),
            },
            Self::FirConvolver(cfg) => {
                if let Some(path) = cfg.ir_path.as_deref().filter(|p| !p.trim().is_empty()) {
                    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
                    format!("FIR 卷积 ({file})")
                } else {
                    "空间卷积器".to_owned()
                }
            }
            Self::Resampler(cfg) => match cfg.target {
                ResamplerRateTarget::Integer2x => "2× 整数倍升频".to_owned(),
                ResamplerRateTarget::Integer4x => "4× 整数倍升频".to_owned(),
                ResamplerRateTarget::MaxHardwareInteger => "最高整数倍升频".to_owned(),
                ResamplerRateTarget::Fixed { sample_rate_hz } => {
                    format!("{:.1} kHz 重采样", f64::from(sample_rate_hz) / 1000.0)
                }
            },
            Self::Crossfeed(_) => "耳机交叉馈送".to_owned(),
            Self::Loudness(cfg) => match cfg.mode {
                LoudnessNormMode::Track => "单曲响度".to_owned(),
                LoudnessNormMode::Album => "专辑响度".to_owned(),
                LoudnessNormMode::EbuR128Target { .. } | LoudnessNormMode::Off => {
                    format!("响度 {:.1} LUFS", f64::from(cfg.target_lufs_tenths) / 10.0)
                }
            },
            Self::GainLimiter(cfg) => format!("限制器 {:.1} dBTP", cfg.ceiling_dbtp),
            Self::DynamicCompressor(_) => "动态压缩".to_owned(),
            Self::StereoMatrix(_) => "声道矩阵".to_owned(),
            Self::PitchTempo(cfg) => {
                format!(
                    "变速 {:.2}× / {:+} st",
                    cfg.speed_factor, cfg.pitch_semitones
                )
            }
        }
    }
}

/// One reorderable, individually toggleable DSP processor node in the active chain or a saved preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DspChainNode {
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub processor: DspProcessorConfig,
}

impl DspChainNode {
    pub fn new(id: impl Into<String>, kind: DspProcessorKind) -> Self {
        Self {
            id: id.into(),
            enabled: true,
            processor: DspProcessorConfig::default_for_kind(kind),
        }
    }

    pub const fn kind(&self) -> DspProcessorKind {
        self.processor.kind()
    }
}

/// Saved user DSP preset (`Vec<DspPreset>` supports empty state, save-as-new, update, and revert).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DspPreset {
    pub id: String,
    pub name: String,
    pub nodes: Vec<DspChainNode>,
}

/// Persisted workspace-level DSP configuration stored in `PlaybackSettings.dsp` (SQLite `settings` table).
///
/// Shared across `dsp.studio` (home canvas block), `dsp.window` (`音频 → DSP…` independent tool window),
/// and the `24px` bottom `信号链` status bar via a single in-memory `Entity<DspState>`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DspWorkspaceSettings {
    /// Master DSP bypass/enable switch (`音频 → 启用 DSP` / `⌥⌘D` / `Ctrl+Alt+D`).
    pub enabled: bool,
    /// Ordered DSP processor chain executed in sequence (`top -> bottom`).
    pub nodes: Vec<DspChainNode>,
    /// Currently selected preset ID (`None` when in `未保存预设` / 0-preset mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_preset_id: Option<String>,
    /// Saved user presets (starts empty `[]` so the zero-preset onboarding flow works out of the box).
    pub presets: Vec<DspPreset>,
}

impl Default for DspWorkspaceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            nodes: Vec::new(),
            selected_preset_id: None,
            presets: Vec::new(),
        }
    }
}

impl<'de> Deserialize<'de> for DspWorkspaceSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            #[serde(default)]
            enabled: Option<bool>,
            #[serde(default)]
            nodes: Vec<DspChainNode>,
            #[serde(default)]
            selected_preset_id: Option<String>,
            #[serde(default)]
            presets: Vec<serde_json::Value>,
            // Legacy SlotA/SlotB fields ignored gracefully if upgrading from an older dev snapshot:
            #[serde(default)]
            active_slot: Option<String>,
        }

        let wire = Wire::deserialize(deserializer)?;
        let enabled = wire.enabled.unwrap_or_else(|| {
            wire.active_slot
                .as_deref()
                .is_none_or(|slot| slot != "bypass")
        });
        let presets = wire
            .presets
            .into_iter()
            .filter_map(|v| serde_json::from_value::<DspPreset>(v).ok())
            .collect();
        Ok(Self {
            enabled,
            nodes: wire.nodes,
            selected_preset_id: wire.selected_preset_id,
            presets,
        })
    }
}

impl DspWorkspaceSettings {
    /// Iterator over currently enabled DSP nodes when the master DSP switch is on.
    pub fn active_nodes(&self) -> impl Iterator<Item = &DspChainNode> {
        let master = self.enabled;
        self.nodes.iter().filter(move |node| master && node.enabled)
    }

    /// Whether master DSP is enabled and at least one processor node in the chain is enabled.
    pub fn has_active_nodes(&self) -> bool {
        self.enabled && self.nodes.iter().any(|n| n.enabled)
    }

    /// Looks up the currently selected saved [`DspPreset`], if any.
    pub fn selected_preset(&self) -> Option<&DspPreset> {
        let id = self.selected_preset_id.as_deref()?;
        self.presets.iter().find(|p| p.id == id)
    }

    /// Returns `true` when a saved preset is selected and `self.nodes` diverges from that preset's nodes,
    /// activating `(已修改)` + `更新此预设 / 另存为新预设 / 还原预设` in the DSP preset toolbar.
    pub fn is_selected_preset_dirty(&self) -> bool {
        let Some(preset) = self.selected_preset() else {
            return false;
        };
        self.nodes != preset.nodes
    }

    /// Resolves a preset by ID (used by offline batch transcode `TranscodeDspSelection::Preset`).
    pub fn find_preset(&self, preset_id: &str) -> Option<&DspPreset> {
        self.presets.iter().find(|p| p.id == preset_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq_builtin_curves_and_ten_processors_roundtrip() {
        assert_eq!(DspProcessorKind::ALL.len(), 10);
        assert_eq!(EqCurvePreset::BUILTIN.len(), 8);
        assert_eq!(ResamplerAlgorithm::ALL.len(), 5);

        for curve in EqCurvePreset::BUILTIN {
            let g31 = curve.gains_31_db();
            assert_eq!(g31.len(), 31);
            let peq = curve.to_peq_bands();
            assert_eq!(peq.len(), 10);
        }

        let mut ws = DspWorkspaceSettings::default();
        for (i, kind) in DspProcessorKind::ALL.into_iter().enumerate() {
            ws.nodes.push(DspChainNode::new(format!("node-{i}"), kind));
        }
        assert!(ws.has_active_nodes());
        ws.presets.push(DspPreset {
            id: "preset-1".to_owned(),
            name: "HD800S 交响母带".to_owned(),
            nodes: ws.nodes.clone(),
        });
        ws.selected_preset_id = Some("preset-1".to_owned());
        assert!(!ws.is_selected_preset_dirty());

        ws.nodes[0].enabled = false;
        assert!(ws.is_selected_preset_dirty());

        let json = serde_json::to_value(&ws).unwrap();
        let back: DspWorkspaceSettings = serde_json::from_value(json).unwrap();
        assert_eq!(back, ws);
    }
}
