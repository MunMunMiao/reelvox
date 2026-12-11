//! Pure-Rust signal analysis for the real-time analyser plugins.
//!
//! Everything here is synchronous, allocation-bounded (buffers are reused by the analysers) and
//! free of any GPUI or engine dependency, so the peak meter, spectrum and oscilloscope plugins —
//! and the future offline spectrogram — share one definition of each measurement.

use serde::{Deserialize, Serialize};

macro_rules! analysis_enum {
    ($($(#[$meta:meta])* pub enum $name:ident { $(#[default] $def:ident $(, $($rest:ident),* $(,)?)? )? })*) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub enum $name {
            $(#[default] $def, $($($rest,)*)?)?
        }
    )*};
}

analysis_enum! {
    /// How a multi-channel stream is presented to an analyser.
    pub enum ChannelMode { #[default] All, StereoLr, MonoMix, MidSide }
    /// How long a peak cap stays before it starts falling.
    pub enum PeakHoldMode { #[default] Off, Hold1_5s, Hold3s, Infinite }
    /// Policy controlling when latched peak-hold caps and clip indicators release.
    pub enum LatchResetMode { #[default] OnTrackChange, Manual }
    /// Meter falloff rate.
    pub enum FalloffSpeed { #[default] Medium, Fast, Slow }
    /// FFT window function.
    pub enum WindowKind { #[default] Hann, BlackmanHarris, Hamming }
    /// Frequency-axis mapping.
    pub enum FreqScale { #[default] Log, Linear }
    /// Tilt compensation, pivoting at 1 kHz.
    pub enum SpectrumSlope { #[default] Flat0, Pink3, Master4_5 }
    /// Peak-cap behaviour over the spectrum bands.
    pub enum SpectrumPeakMode { #[default] Off, Decay, Infinite }
    /// Oscilloscope trigger.
    pub enum TriggerMode { #[default] Rising, Falling, FreeRun }
    /// Persistence trail depth.
    pub enum TrailLevel { #[default] Off, Light, Heavy }
}

/// Channel labels matching [`extract_channel_frames`].
pub fn channel_labels(channels: usize, mode: ChannelMode) -> Vec<&'static str> {
    match mode {
        ChannelMode::All => all_labels(channels),
        ChannelMode::StereoLr => {
            if channels <= 1 {
                vec!["M"]
            } else {
                vec!["L", "R"]
            }
        }
        ChannelMode::MonoMix => vec!["M"],
        ChannelMode::MidSide => vec!["Mid", "Side"],
    }
}

const EXTRA_LABELS: [&str; 16] = [
    "Ch1", "Ch2", "Ch3", "Ch4", "Ch5", "Ch6", "Ch7", "Ch8", "Ch9", "Ch10", "Ch11", "Ch12", "Ch13",
    "Ch14", "Ch15", "Ch16",
];

fn all_labels(channels: usize) -> Vec<&'static str> {
    match channels {
        0 => Vec::new(),
        1 => vec!["M"],
        2 => vec!["L", "R"],
        4 => vec!["L", "R", "SL", "SR"],
        6 => vec!["L", "R", "C", "LFE", "SL", "SR"],
        8 => vec!["L", "R", "C", "LFE", "BL", "BR", "SL", "SR"],
        other => EXTRA_LABELS.iter().take(other.min(16)).copied().collect(),
    }
}

/// Splits (or downmixes) interleaved frames into per-lane contiguous buffers.
pub fn extract_channel_frames(
    interleaved: &[f32],
    channels: usize,
    mode: ChannelMode,
    out: &mut Vec<Vec<f32>>,
) {
    let wanted = match mode {
        ChannelMode::All => channels,
        ChannelMode::StereoLr => channels.min(2),
        ChannelMode::MonoMix => channels.min(1),
        ChannelMode::MidSide => 2,
    };
    out.truncate(wanted);
    while out.len() < wanted {
        out.push(Vec::new());
    }
    for buffer in out.iter_mut() {
        buffer.clear();
    }
    if channels == 0 {
        return;
    }
    let frames = interleaved.len() / channels;
    let sample = |frame: usize, channel: usize| interleaved[frame * channels + channel];
    match mode {
        ChannelMode::All | ChannelMode::StereoLr => {
            for (channel, buffer) in out.iter_mut().enumerate() {
                buffer.reserve(frames);
                buffer.extend((0..frames).map(|frame| sample(frame, channel)));
            }
        }
        ChannelMode::MonoMix => {
            let lanes = channels as f32;
            let buffer = &mut out[0];
            buffer.reserve(frames);
            buffer.extend((0..frames).map(|frame| {
                (0..channels)
                    .map(|channel| sample(frame, channel))
                    .sum::<f32>()
                    / lanes
            }));
        }
        ChannelMode::MidSide => {
            let (left, right) = out.split_at_mut(1);
            let left = &mut left[0];
            let right = &mut right[0];
            left.reserve(frames);
            right.reserve(frames);
            for frame in 0..frames {
                let l = sample(frame, 0);
                if channels >= 2 {
                    let r = sample(frame, 1);
                    left.push((l + r) * 0.5);
                    right.push((l - r) * 0.5);
                } else {
                    // A mono source has no side energy.
                    left.push(l);
                    right.push(0.0);
                }
            }
        }
    }
}

/// Linear amplitude to dBFS, clamped to `[floor_db, +6]`. Silence and non-finite input read at
/// the floor.
pub fn linear_to_dbfs(linear: f32, floor_db: f32) -> f32 {
    let magnitude = linear.abs();
    let floor = floor_db.min(6.0);
    if !magnitude.is_finite() || magnitude <= f32::MIN_POSITIVE {
        return floor;
    }
    let db = 20.0 * magnitude.log10();
    if !db.is_finite() {
        return floor;
    }
    db.clamp(floor, 6.0)
}

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// Twelve-tone equal-temperament note name for a frequency (`440 Hz → A4`), if it maps to the
/// MIDI range.
pub fn freq_to_note(hz: f32) -> Option<String> {
    if !hz.is_finite() || hz <= 0.0 {
        return None;
    }
    let midi = 69.0 + 12.0 * (f64::from(hz) / 440.0).log2();
    if !midi.is_finite() || !(0.0..=127.0).contains(&midi) {
        return None;
    }
    let note = midi.round() as usize;
    let name = NOTE_NAMES[note % 12];
    let octave = note as i32 / 12 - 1;
    Some(format!("{name}{octave}"))
}

/// Pearson correlation of two lanes in `[-1, 1]`; `+1` in phase, `-1` inverted, `0` silent or
/// orthogonal.
pub fn stereo_correlation(left: &[f32], right: &[f32]) -> f32 {
    let frames = left.len().min(right.len());
    if frames == 0 {
        return 0.0;
    }
    let (mut dot, mut left_energy, mut right_energy) = (0.0f64, 0.0f64, 0.0f64);
    for frame in 0..frames {
        let l = f64::from(left[frame]);
        let r = f64::from(right[frame]);
        dot += l * r;
        left_energy += l * l;
        right_energy += r * r;
    }
    if left_energy <= f64::EPSILON || right_energy <= f64::EPSILON {
        return 0.0;
    }
    let correlation = dot / (left_energy.sqrt() * right_energy.sqrt());
    if correlation.is_finite() {
        (correlation as f32).clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

impl FalloffSpeed {
    fn db_per_sec(self) -> f32 {
        match self {
            Self::Fast => 36.0,
            Self::Medium => 20.0,
            Self::Slow => 10.0,
        }
    }

    /// Normalised-units-per-second decay for spectra and peak caps.
    fn units_per_sec(self) -> f32 {
        match self {
            Self::Fast => 6.0,
            Self::Medium => 2.5,
            Self::Slow => 1.0,
        }
    }
}

impl PeakHoldMode {
    fn hold_secs(self) -> f32 {
        match self {
            Self::Off => 0.0,
            Self::Hold1_5s => 1.5,
            Self::Hold3s => 3.0,
            Self::Infinite => f32::INFINITY,
        }
    }
}

/// One meter lane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakChannelState {
    pub peak_db: f32,
    pub rms_db: f32,
    pub hold_db: f32,
    pub clipped: bool,
}

const SILENT_DB: f32 = -120.0;

fn silent_channel() -> PeakChannelState {
    PeakChannelState {
        peak_db: SILENT_DB,
        rms_db: SILENT_DB,
        hold_db: SILENT_DB,
        clipped: false,
    }
}

#[derive(Debug, Clone, Copy)]
struct PeakLaneMeta {
    hold_released: bool,
    rms_target: f32,
}

impl Default for PeakLaneMeta {
    fn default() -> Self {
        Self {
            hold_released: false,
            rms_target: SILENT_DB,
        }
    }
}

/// Peak + RMS + clip meter with configurable hold and falloff ballistics.
#[derive(Debug)]
pub struct PeakMeterEngine {
    channels: Vec<PeakChannelState>,
    hold_timers: Vec<f32>,
    meta: Vec<PeakLaneMeta>,
}

impl PeakMeterEngine {
    pub fn new(channels: usize) -> Self {
        let channels = channels.max(1);
        Self {
            channels: vec![silent_channel(); channels],
            hold_timers: vec![0.0; channels],
            meta: vec![PeakLaneMeta::default(); channels],
        }
    }

    /// Resizes the lane count without disturbing existing lanes' live ballistics.
    pub fn resize(&mut self, channels: usize) {
        let channels = channels.max(1);
        self.channels.resize(channels, silent_channel());
        self.hold_timers.resize(channels, 0.0);
        self.meta.resize(channels, PeakLaneMeta::default());
    }

    pub fn update(
        &mut self,
        channels: &[Vec<f32>],
        active: bool,
        dt_secs: f32,
        floor_db: f32,
        hold: PeakHoldMode,
        falloff: FalloffSpeed,
    ) {
        if channels.len() > self.channels.len() {
            self.resize(channels.len());
        }
        let rate = falloff.db_per_sec();
        let dt = dt_secs.max(0.0);
        let floor_snap = floor_db + 0.05;
        for (index, ((state, timer), lane)) in self
            .channels
            .iter_mut()
            .zip(&mut self.hold_timers)
            .zip(&mut self.meta)
            .enumerate()
        {
            let block = channels.get(index).map(Vec::as_slice).unwrap_or(&[]);
            let has_block = active && !block.is_empty();
            let (instant_peak_db, clipped_now) = if has_block {
                let (mut peak, mut sq) = (0.0f32, 0.0f64);
                for &s in block {
                    peak = peak.max(s.abs());
                    sq += f64::from(s) * f64::from(s);
                }
                let rms = (sq / block.len() as f64).sqrt() as f32;
                lane.rms_target = linear_to_dbfs(rms, SILENT_DB);
                (linear_to_dbfs(peak, SILENT_DB), peak >= 1.0 - 1.0e-6)
            } else {
                if !active {
                    lane.rms_target = SILENT_DB;
                }
                (SILENT_DB, false)
            };

            let decayed_peak = state.peak_db - rate * dt;
            state.peak_db = if has_block {
                instant_peak_db.max(decayed_peak)
            } else {
                decayed_peak
            };
            if state.peak_db <= floor_snap && (!has_block || instant_peak_db <= floor_db) {
                state.peak_db = if !active || (has_block && instant_peak_db <= SILENT_DB + 0.05) {
                    SILENT_DB
                } else if has_block {
                    state.peak_db.max(instant_peak_db)
                } else {
                    state.peak_db.max(SILENT_DB)
                };
            }

            let target = lane.rms_target;
            if active && target > floor_db {
                // Smooth RMS with ~55 ms VU-like integration while keeping peak attack instantaneous.
                let rms_alpha = 1.0 - (-dt / 0.055).exp();
                let current_rms = state.rms_db.max(floor_db);
                state.rms_db = (current_rms + (target - current_rms) * rms_alpha).max(floor_db);
            } else {
                let decayed_rms = state.rms_db - rate * dt;
                state.rms_db = if decayed_rms <= floor_snap {
                    if !active || target <= SILENT_DB + 0.05 {
                        SILENT_DB
                    } else {
                        target
                    }
                } else {
                    decayed_rms
                };
            }

            state.clipped |= clipped_now;

            match hold {
                PeakHoldMode::Off => {
                    state.hold_db = state.peak_db;
                    *timer = 0.0;
                    lane.hold_released = false;
                }
                PeakHoldMode::Infinite => {
                    if lane.hold_released {
                        let next_hold = (state.hold_db - rate * dt).max(state.peak_db);
                        if next_hold <= floor_snap && (!has_block || instant_peak_db <= floor_db) {
                            state.hold_db =
                                if !active || (has_block && instant_peak_db <= SILENT_DB + 0.05) {
                                    SILENT_DB
                                } else {
                                    instant_peak_db
                                };
                            lane.hold_released = false;
                        } else if has_block && next_hold <= instant_peak_db + 0.05 {
                            state.hold_db = next_hold.max(instant_peak_db);
                            lane.hold_released = false;
                        } else {
                            state.hold_db = next_hold;
                        }
                    } else if has_block && instant_peak_db >= state.hold_db {
                        state.hold_db = instant_peak_db;
                    }
                }
                PeakHoldMode::Hold1_5s | PeakHoldMode::Hold3s => {
                    lane.hold_released = false;
                    if has_block && instant_peak_db >= state.hold_db && instant_peak_db > floor_db {
                        state.hold_db = instant_peak_db;
                        *timer = hold.hold_secs();
                    } else if *timer > 0.0 {
                        *timer = (*timer - dt).max(0.0);
                    } else {
                        let next_hold = (state.hold_db - rate * dt).max(state.peak_db);
                        state.hold_db = if next_hold <= floor_snap
                            && (!has_block || instant_peak_db <= floor_db)
                        {
                            SILENT_DB
                        } else {
                            next_hold
                        };
                    }
                }
            }
        }
    }

    /// Smoothly unlocks latched peak-hold caps (including `Infinite`) and clears clip flags
    /// without snapping live peak/RMS bars. Re-engages automatically once each cap meets the new
    /// signal or reaches the floor.
    pub fn release_latches(&mut self) {
        for ((state, timer), lane) in self
            .channels
            .iter_mut()
            .zip(&mut self.hold_timers)
            .zip(&mut self.meta)
        {
            state.clipped = false;
            *timer = 0.0;
            lane.hold_released = true;
        }
    }

    pub fn reset_hold_and_clip(&mut self) {
        for ((state, timer), lane) in self
            .channels
            .iter_mut()
            .zip(&mut self.hold_timers)
            .zip(&mut self.meta)
        {
            state.hold_db = state.peak_db;
            state.clipped = false;
            *timer = 0.0;
            lane.hold_released = false;
        }
    }

    pub fn channels(&self) -> &[PeakChannelState] {
        &self.channels
    }

    pub fn clear(&mut self) {
        self.channels.fill(silent_channel());
        self.hold_timers.fill(0.0);
        self.meta.fill(PeakLaneMeta::default());
    }

    /// `true` when the signal stopped and every lane has fallen back to the floor: the view can
    /// stop requesting animation frames.
    pub fn is_settled(&self, active: bool, floor_db: f32, hold: PeakHoldMode) -> bool {
        let threshold = floor_db + 0.05;
        !active
            && self.channels.iter().zip(&self.meta).all(|(state, lane)| {
                state.peak_db <= threshold
                    && state.rms_db <= threshold
                    && ((hold == PeakHoldMode::Infinite && !lane.hold_released)
                        || state.hold_db <= threshold)
            })
    }
}

impl SpectrumSlope {
    fn db_per_octave(self) -> f32 {
        match self {
            Self::Flat0 => 0.0,
            Self::Pink3 => 3.0,
            Self::Master4_5 => 4.5,
        }
    }
}

/// Everything one spectrum lane needs per frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectrumConfig {
    pub fft_size: usize,
    pub bands: usize,
    pub window: WindowKind,
    pub scale: FreqScale,
    pub floor_db: f32,
    pub slope: SpectrumSlope,
    pub smoothing: FalloffSpeed,
    pub peak_mode: SpectrumPeakMode,
}

impl Default for SpectrumConfig {
    fn default() -> Self {
        Self {
            fft_size: 2048,
            bands: 64,
            window: WindowKind::Hann,
            scale: FreqScale::Log,
            floor_db: -90.0,
            slope: SpectrumSlope::Flat0,
            smoothing: FalloffSpeed::Medium,
            peak_mode: SpectrumPeakMode::Decay,
        }
    }
}

/// One lane's normalised band levels (`0.0..=1.0`) and peak caps.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpectrumSeries {
    pub levels: Vec<f32>,
    pub caps: Vec<f32>,
}

const SUPPORTED_FFT_SIZES: [usize; 4] = [1024, 2048, 4096, 8192];

fn sanitize_fft_size(size: usize) -> usize {
    SUPPORTED_FFT_SIZES
        .iter()
        .copied()
        .find(|supported| *supported >= size)
        .unwrap_or(8192)
}

pub(crate) fn build_window(kind: WindowKind, size: usize) -> Vec<f32> {
    let denominator = (size.saturating_sub(1)).max(1) as f32;
    (0..size)
        .map(|index| {
            let t = index as f32 / denominator;
            let phase = std::f32::consts::TAU * t;
            match kind {
                WindowKind::Hann => 0.5 - 0.5 * phase.cos(),
                WindowKind::BlackmanHarris => {
                    0.358_75 - 0.488_29 * phase.cos() + 0.141_28 * (2.0 * phase).cos()
                        - 0.011_68 * (3.0 * phase).cos()
                }
                WindowKind::Hamming => 0.54 - 0.46 * phase.cos(),
            }
        })
        .collect()
}

/// Precomputes `e^{-i 2π k / n}` twiddles for half-size real-FFT unpacking (`0..=n/4`).
pub(crate) fn build_rfft_twiddles(n: usize) -> Vec<(f32, f32)> {
    (0..=n / 4)
        .map(|k| {
            let angle = -std::f64::consts::TAU * k as f64 / n as f64;
            (angle.cos() as f32, angle.sin() as f32)
        })
        .collect()
}

/// Reusable radix-2/4 Cooley-Tukey FFT plan with precomputed swap pairs and stage twiddles.
#[derive(Debug, Clone, Default)]
pub(crate) struct FftPlan {
    n: usize,
    bitrev_swaps: Vec<(u32, u32)>,
    twiddles_re: Vec<f32>,
    twiddles_im: Vec<f32>,
}

impl FftPlan {
    pub(crate) fn new(n: usize) -> Self {
        if n < 2 || !n.is_power_of_two() {
            return Self {
                n: 0,
                bitrev_swaps: Vec::new(),
                twiddles_re: Vec::new(),
                twiddles_im: Vec::new(),
            };
        }
        let bits = n.trailing_zeros();
        let mut bitrev_swaps = Vec::with_capacity(n / 2);
        for index in 0..n {
            let rev = index.reverse_bits() >> (usize::BITS - bits);
            if index < rev {
                bitrev_swaps.push((index as u32, rev as u32));
            }
        }
        let mut twiddles_re = Vec::with_capacity(n);
        let mut twiddles_im = Vec::with_capacity(n);
        // Stages 0 (half = 1) and 1 (half = 2) are specialized in `transform`, so twiddles start at half = 4.
        let mut half = 4usize;
        while half < n {
            let len = half << 1;
            let angle_step = -std::f64::consts::TAU / len as f64;
            for k in 0..half {
                let angle = angle_step * k as f64;
                twiddles_re.push(angle.cos() as f32);
                twiddles_im.push(angle.sin() as f32);
            }
            half = len;
        }
        Self {
            n,
            bitrev_swaps,
            twiddles_re,
            twiddles_im,
        }
    }

    pub(crate) fn transform(&self, re: &mut [f32], im: &mut [f32]) {
        let n = self.n;
        if n < 2 || re.len() < n || im.len() < n {
            return;
        }
        let re = &mut re[..n];
        let im = &mut im[..n];
        for &(i, j) in &self.bitrev_swaps {
            re.swap(i as usize, j as usize);
            im.swap(i as usize, j as usize);
        }
        if n == 2 {
            let (ar, ai) = (re[0], im[0]);
            let (br, bi) = (re[1], im[1]);
            re[0] = ar + br;
            im[0] = ai + bi;
            re[1] = ar - br;
            im[1] = ai - bi;
            return;
        }
        // Fused radix-4 pass covering Stage 0 (len = 2) and Stage 1 (len = 4) with zero twiddle muls.
        for (rc, ic) in re
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(im.as_chunks_mut::<4>().0)
        {
            let [r0, r1, r2, r3] = *rc;
            let [i0, i1, i2, i3] = *ic;

            let t0r = r0 + r1;
            let t0i = i0 + i1;
            let t1r = r0 - r1;
            let t1i = i0 - i1;
            let t2r = r2 + r3;
            let t2i = i2 + i3;
            let t3r = r2 - r3;
            let t3i = i2 - i3;

            *rc = [t0r + t2r, t1r + t3i, t0r - t2r, t1r - t3i];
            *ic = [t0i + t2i, t1i - t3r, t0i - t2i, t1i + t3r];
        }
        let mut tw_offset = 0usize;
        let mut half = 4usize;
        while half < n {
            let len = half << 1;
            let tw_re = &self.twiddles_re[tw_offset..tw_offset + half];
            let tw_im = &self.twiddles_im[tw_offset..tw_offset + half];
            for (re_chunk, im_chunk) in re.chunks_exact_mut(len).zip(im.chunks_exact_mut(len)) {
                let (re_a, re_b) = re_chunk.split_at_mut(half);
                let (im_a, im_b) = im_chunk.split_at_mut(half);
                for (((((ar, br), ai), bi), &wr), &wi) in re_a
                    .iter_mut()
                    .zip(re_b.iter_mut())
                    .zip(im_a.iter_mut())
                    .zip(im_b.iter_mut())
                    .zip(tw_re)
                    .zip(tw_im)
                {
                    let tr = *br * wr - *bi * wi;
                    let ti = *br * wi + *bi * wr;
                    let a_r = *ar;
                    let a_i = *ai;
                    *ar = a_r + tr;
                    *ai = a_i + ti;
                    *br = a_r - tr;
                    *bi = a_i - ti;
                }
            }
            tw_offset += half;
            half = len;
        }
    }
}

/// Fast IEEE-754 base-2 logarithm for positive normal finite `f32` values.
/// Max error is `< 1e-5` in `log2` (`< 0.00003 dB` in `10 * log10`), branchless and SIMD-friendly.
#[inline]
pub(crate) fn fast_log2_f32(x: f32) -> f32 {
    let bits = x.to_bits();
    let adjust = u32::from((bits & 0x007f_ffff) >= 0x0035_04f3);
    let exp = ((bits >> 23) as i32) - 127 + (adjust as i32);
    let m = f32::from_bits((bits & 0x007f_ffff) | (0x3f80_0000 - (adjust << 23)));
    let d = m - 1.0;
    let p = (((((-0.206_858_13_f32 * d + 0.318_407_1) * d - 0.366_413_27) * d + 0.479_793_88) * d
        - 0.721_208_45)
        * d
        + 1.442_701_8)
        * d;
    exp as f32 + p
}

/// In-place iterative radix-2 Cooley-Tukey FFT. `re` and `im` are the same power-of-two length.
#[cfg(test)]
pub(crate) fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len().min(im.len());
    if n < 2 || !n.is_power_of_two() {
        return;
    }
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let angle = -std::f64::consts::TAU / len as f64;
        let (step_re, step_im) = (angle.cos(), angle.sin());
        for start in (0..n).step_by(len) {
            let (mut wr, mut wi) = (1.0f64, 0.0f64);
            for k in 0..len / 2 {
                let a = start + k;
                let b = a + len / 2;
                let (br, bi) = (f64::from(re[b]), f64::from(im[b]));
                let tr = (br * wr - bi * wi) as f32;
                let ti = (br * wi + bi * wr) as f32;
                let (ar, ai) = (re[a], im[a]);
                re[a] = ar + tr;
                im[a] = ai + ti;
                re[b] = ar - tr;
                im[b] = ai - ti;
                let next_re = wr * step_re - wi * step_im;
                wi = wr * step_im + wi * step_re;
                wr = next_re;
            }
        }
        len <<= 1;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BandPlanKey {
    transform_size: usize,
    bands: usize,
    sample_rate: u32,
    scale: FreqScale,
    slope: SpectrumSlope,
}

#[derive(Debug, Clone, Copy)]
struct BandSpec {
    centre_bin: f32,
    first: usize,
    last: usize,
    slope_offset: f32,
}

/// Realtime FFT spectrum with per-lane band levels and peak caps.
#[derive(Debug)]
pub struct SpectrumAnalyzer {
    fft_size: usize,
    transform_size: usize,
    bands: usize,
    fft_full: FftPlan,
    fft_half: FftPlan,
    rfft_twiddles: Vec<(f32, f32)>,
    re: Vec<f32>,
    im: Vec<f32>,
    window: Vec<f32>,
    window_sum: f32,
    window_kind: WindowKind,
    magnitude: Vec<f32>,
    magnitude_b: Vec<f32>,
    band_plan_key: Option<BandPlanKey>,
    band_specs: Vec<BandSpec>,
    targets: Vec<Vec<f32>>,
    caps_released: Vec<Vec<bool>>,
    series: Vec<SpectrumSeries>,
}

impl SpectrumAnalyzer {
    pub fn new(fft_size: usize) -> Self {
        let fft_size = sanitize_fft_size(fft_size);
        Self {
            fft_size,
            transform_size: zero_padded_fft_size(fft_size),
            bands: 0,
            fft_full: FftPlan::new(0),
            fft_half: FftPlan::new(0),
            rfft_twiddles: Vec::new(),
            re: Vec::new(),
            im: Vec::new(),
            window: Vec::new(),
            window_sum: 0.0,
            window_kind: WindowKind::Hann,
            magnitude: Vec::new(),
            magnitude_b: Vec::new(),
            band_plan_key: None,
            band_specs: Vec::new(),
            targets: Vec::new(),
            caps_released: Vec::new(),
            series: Vec::new(),
        }
    }

    pub fn update(
        &mut self,
        channels: &[Vec<f32>],
        sample_rate: u32,
        active: bool,
        dt_secs: f32,
        cfg: SpectrumConfig,
    ) {
        self.ensure_layout(cfg);
        let lanes = if channels.is_empty() {
            self.series.len().max(1)
        } else {
            channels.len().max(1)
        };
        self.series.truncate(lanes);
        self.targets.truncate(lanes);
        self.caps_released.truncate(lanes);
        while self.series.len() < lanes {
            let bands = self.bands;
            self.series.push(SpectrumSeries {
                levels: vec![0.0; bands],
                caps: vec![0.0; bands],
            });
            self.targets.push(vec![0.0; bands]);
            self.caps_released.push(vec![false; bands]);
        }
        for series in &mut self.series {
            series.levels.resize(self.bands, 0.0);
            series.caps.resize(self.bands, 0.0);
        }
        for target in &mut self.targets {
            target.resize(self.bands, 0.0);
        }
        for flags in &mut self.caps_released {
            flags.resize(self.bands, false);
        }
        if active {
            self.ensure_band_plan(sample_rate, &cfg);
            let mut pending_lane: Option<usize> = None;
            for index in 0..lanes {
                let block = channels.get(index).map_or(&[][..], Vec::as_slice);
                if block.is_empty() {
                    continue;
                }
                if let Some(first) = pending_lane.take() {
                    let first_block = channels[first].as_slice();
                    self.compute_pair_targets(first, first_block, index, block, &cfg);
                } else {
                    pending_lane = Some(index);
                }
            }
            if let Some(single) = pending_lane {
                let block = channels[single].as_slice();
                self.compute_single_targets(single, block, &cfg);
            }
        } else {
            for target in &mut self.targets {
                target.fill(0.0);
            }
        }
        self.smooth_lanes(dt_secs, &cfg);
    }

    pub fn series(&self) -> &[SpectrumSeries] {
        &self.series
    }

    /// Smoothly unlocks held peak caps (including `Infinite`) without clearing live spectrum bars.
    /// Each cap glides down and re-latches once it meets the new signal or settles to zero.
    pub fn release_latches(&mut self) {
        for flags in &mut self.caps_released {
            flags.fill(true);
        }
    }

    pub fn reset_peaks(&mut self) {
        for (series, flags) in self.series.iter_mut().zip(&mut self.caps_released) {
            series.caps.clone_from(&series.levels);
            flags.fill(false);
        }
    }

    pub fn clear(&mut self) {
        for series in &mut self.series {
            series.levels.fill(0.0);
        }
        for target in &mut self.targets {
            target.fill(0.0);
        }
        self.clear_peaks();
    }

    pub fn clear_peaks(&mut self) {
        for (series, flags) in self.series.iter_mut().zip(&mut self.caps_released) {
            series.caps.fill(0.0);
            flags.fill(false);
        }
    }

    pub fn is_settled(&self, active: bool, peak_mode: SpectrumPeakMode) -> bool {
        !active
            && self
                .series
                .iter()
                .zip(&self.caps_released)
                .all(|(series, released)| {
                    series.levels.iter().all(|level| *level <= 0.002)
                        && series.caps.iter().zip(released).all(|(cap, is_released)| {
                            (peak_mode == SpectrumPeakMode::Infinite && !*is_released)
                                || *cap <= 0.002
                        })
                })
    }

    /// Pixel-normalised position (`0.0..=1.0`) to frequency.
    pub fn bin_norm_to_freq(norm: f32, sample_rate: u32, scale: FreqScale) -> f32 {
        if sample_rate == 0 {
            return 0.0;
        }
        let norm = if norm.is_finite() {
            norm.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let nyquist = sample_rate as f32 / 2.0;
        match scale {
            FreqScale::Linear => norm * nyquist,
            FreqScale::Log => {
                let high = 20_000.0f32.min(nyquist);
                let low = 20.0f32.min(high);
                if high <= low {
                    low
                } else {
                    low * (high / low).powf(norm)
                }
            }
        }
    }

    /// Frequency to pixel-normalised position (`0.0..=1.0`).
    pub fn freq_to_norm(hz: f32, sample_rate: u32, scale: FreqScale) -> f32 {
        if sample_rate == 0 || !hz.is_finite() || hz <= 0.0 {
            return 0.0;
        }
        let nyquist = sample_rate as f32 / 2.0;
        match scale {
            FreqScale::Linear => (hz / nyquist).clamp(0.0, 1.0),
            FreqScale::Log => {
                let high = 20_000.0f32.min(nyquist);
                let low = 20.0f32.min(high).max(f32::MIN_POSITIVE);
                if high <= low {
                    0.0
                } else {
                    ((hz / low).ln() / (high / low).ln()).clamp(0.0, 1.0)
                }
            }
        }
    }

    fn ensure_layout(&mut self, cfg: SpectrumConfig) {
        let size = sanitize_fft_size(cfg.fft_size);
        let transform_size = zero_padded_fft_size(size);
        if self.fft_size != size || self.re.len() != transform_size {
            let half = transform_size / 2;
            self.fft_size = size;
            self.transform_size = transform_size;
            self.fft_full = FftPlan::new(transform_size);
            self.fft_half = FftPlan::new(half);
            self.rfft_twiddles = build_rfft_twiddles(transform_size);
            self.re = vec![0.0; transform_size];
            self.im = vec![0.0; transform_size];
            self.magnitude = vec![0.0; half];
            self.magnitude_b = vec![0.0; half];
            self.window.clear();
            self.band_plan_key = None;
        }
        if self.window.len() != size || self.window_kind != cfg.window {
            self.window = build_window(cfg.window, size);
            self.window_sum = self.window.iter().sum::<f32>().max(f32::MIN_POSITIVE);
            self.window_kind = cfg.window;
        }
        let bands = cfg.bands.clamp(1, 512);
        if self.bands != bands {
            self.bands = bands;
            self.series.clear();
            self.targets.clear();
            self.caps_released.clear();
            self.band_plan_key = None;
        }
    }

    fn ensure_band_plan(&mut self, sample_rate: u32, cfg: &SpectrumConfig) {
        let key = BandPlanKey {
            transform_size: self.transform_size,
            bands: self.bands,
            sample_rate,
            scale: cfg.scale,
            slope: cfg.slope,
        };
        if self.band_plan_key == Some(key) {
            return;
        }
        self.band_plan_key = Some(key);
        self.band_specs.clear();
        let last_bin = (self.transform_size / 2).saturating_sub(1);
        if sample_rate == 0 || last_bin == 0 || self.bands == 0 {
            return;
        }
        let bands = self.bands;
        let inv_sr_m = self.transform_size as f32 / sample_rate as f32;
        let slope_per_oct = cfg.slope.db_per_octave();
        let hz_to_bin = |freq: f32| {
            let bin = freq * inv_sr_m;
            if bin.is_finite() {
                bin.clamp(0.0, last_bin as f32)
            } else {
                0.0
            }
        };
        self.band_specs.reserve(bands);
        for band in 0..bands {
            let low_freq =
                Self::bin_norm_to_freq(band as f32 / bands as f32, sample_rate, cfg.scale);
            let high_freq =
                Self::bin_norm_to_freq((band + 1) as f32 / bands as f32, sample_rate, cfg.scale);
            let low_bin = hz_to_bin(low_freq);
            let high_bin = hz_to_bin(high_freq).max(low_bin);
            let centre = match cfg.scale {
                FreqScale::Log => (low_freq.max(1.0) * high_freq.max(1.0)).sqrt(),
                FreqScale::Linear => (low_freq + high_freq) * 0.5,
            };
            let centre_bin = hz_to_bin(centre);
            let (first, last) = if high_bin - low_bin >= 1.0 {
                let first = (low_bin.ceil() as usize).clamp(1, last_bin);
                let last = (high_bin.floor() as usize).clamp(first, last_bin);
                (first, last)
            } else {
                (1, 0)
            };
            let slope_offset = if slope_per_oct == 0.0 {
                0.0
            } else {
                slope_per_oct * (centre.max(1.0) / 1000.0).log2()
            };
            self.band_specs.push(BandSpec {
                centre_bin,
                first,
                last,
                slope_offset,
            });
        }
    }

    fn compute_pair_targets(
        &mut self,
        idx_a: usize,
        samples_a: &[f32],
        idx_b: usize,
        samples_b: &[f32],
        cfg: &SpectrumConfig,
    ) {
        if self.band_specs.is_empty() {
            self.targets[idx_a].fill(0.0);
            self.targets[idx_b].fill(0.0);
            return;
        }
        let n = self.fft_size;
        let m = self.transform_size;
        let half = m / 2;
        self.re.fill(0.0);
        self.im.fill(0.0);
        let take_a = samples_a.len().min(n);
        let off_a = n - take_a;
        for (k, &s) in samples_a[samples_a.len() - take_a..].iter().enumerate() {
            self.re[off_a + k] = s * self.window[off_a + k];
        }
        let take_b = samples_b.len().min(n);
        let off_b = n - take_b;
        for (k, &s) in samples_b[samples_b.len() - take_b..].iter().enumerate() {
            self.im[off_b + k] = s * self.window[off_b + k];
        }
        self.fft_full.transform(&mut self.re, &mut self.im);

        let scale = 2.0 / self.window_sum;
        let half_scale = 1.0 / self.window_sum;
        self.magnitude[0] = self.re[0].abs() * scale;
        self.magnitude_b[0] = self.im[0].abs() * scale;
        for k in 1..half {
            let mirror = m - k;
            let (zr_k, zi_k) = (self.re[k], self.im[k]);
            let (zr_m, zi_m) = (self.re[mirror], self.im[mirror]);
            let a_re = zr_k + zr_m;
            let a_im = zi_k - zi_m;
            let b_re = zi_k + zi_m;
            let b_im = zr_m - zr_k;
            self.magnitude[k] = (a_re * a_re + a_im * a_im).sqrt() * half_scale;
            self.magnitude_b[k] = (b_re * b_re + b_im * b_im).sqrt() * half_scale;
        }
        Self::fill_targets(
            &self.magnitude,
            &self.band_specs,
            cfg.floor_db,
            &mut self.targets[idx_a],
        );
        Self::fill_targets(
            &self.magnitude_b,
            &self.band_specs,
            cfg.floor_db,
            &mut self.targets[idx_b],
        );
    }

    fn compute_single_targets(&mut self, idx: usize, samples: &[f32], cfg: &SpectrumConfig) {
        if self.band_specs.is_empty() {
            self.targets[idx].fill(0.0);
            return;
        }
        let n = self.fft_size;
        let m = self.transform_size;
        let half = m / 2;
        self.re[..half].fill(0.0);
        self.im[..half].fill(0.0);
        let take = samples.len().min(n);
        let offset = n - take;
        let src = &samples[samples.len() - take..];
        for (k, &s) in src.iter().enumerate() {
            let pos = offset + k;
            let w = s * self.window[pos];
            if pos & 1 == 0 {
                self.re[pos >> 1] = w;
            } else {
                self.im[pos >> 1] = w;
            }
        }
        self.fft_half
            .transform(&mut self.re[..half], &mut self.im[..half]);

        let scale = 2.0 / self.window_sum;
        self.magnitude[0] = (self.re[0] + self.im[0]).abs() * scale;
        for k in 1..=half / 2 {
            let mirror = half - k;
            let (zr_k, zi_k) = (self.re[k], self.im[k]);
            let (zr_m, zi_m) = (self.re[mirror], self.im[mirror]);
            let e_re = 0.5 * (zr_k + zr_m);
            let e_im = 0.5 * (zi_k - zi_m);
            let o_re = 0.5 * (zi_k + zi_m);
            let o_im = -0.5 * (zr_k - zr_m);
            let (wr, wi) = self.rfft_twiddles[k];
            let tr = wr * o_re - wi * o_im;
            let ti = wr * o_im + wi * o_re;
            let xk_re = e_re + tr;
            let xk_im = e_im + ti;
            self.magnitude[k] = (xk_re * xk_re + xk_im * xk_im).sqrt() * scale;
            let xm_re = e_re - tr;
            let xm_im = ti - e_im;
            self.magnitude[mirror] = (xm_re * xm_re + xm_im * xm_im).sqrt() * scale;
        }
        Self::fill_targets(
            &self.magnitude,
            &self.band_specs,
            cfg.floor_db,
            &mut self.targets[idx],
        );
    }

    fn fill_targets(magnitude: &[f32], specs: &[BandSpec], floor_db: f32, out: &mut [f32]) {
        const DB_PER_LOG2: f32 = 20.0 * std::f32::consts::LOG10_2;
        let inv_range = 1.0 / (-floor_db).max(1.0);
        for (slot, spec) in out.iter_mut().zip(specs) {
            let mut peak = interpolate_magnitude(magnitude, spec.centre_bin);
            if spec.first <= spec.last {
                for &value in &magnitude[spec.first..=spec.last] {
                    peak = peak.max(value);
                }
            }
            let db = if peak > f32::MIN_POSITIVE {
                DB_PER_LOG2 * fast_log2_f32(peak)
            } else {
                -160.0
            } + spec.slope_offset;
            *slot = ((db - floor_db) * inv_range).clamp(0.0, 1.0);
        }
    }

    fn smooth_lanes(&mut self, dt_secs: f32, cfg: &SpectrumConfig) {
        let bands = self.bands;
        let dt = dt_secs.max(0.0);
        let speed = cfg.smoothing.units_per_sec();
        let attack_alpha = 1.0 - (-dt / 0.014).exp();
        let release_tau = match cfg.smoothing {
            FalloffSpeed::Fast => 0.065,
            FalloffSpeed::Medium => 0.14,
            FalloffSpeed::Slow => 0.28,
        };
        let release_alpha = 1.0 - (-dt / release_tau).exp();
        let cap_decay = speed * 0.45 * dt;
        for index in 0..self.series.len() {
            let series = &mut self.series[index];
            let targets = &self.targets[index];
            let released = &mut self.caps_released[index];
            for band in 0..bands {
                let target = targets[band];
                let current = series.levels[band];
                let mut next = if target >= current {
                    current + (target - current) * attack_alpha
                } else {
                    current + (target - current) * release_alpha
                };
                if target < 0.001 && next < 0.002 {
                    next = 0.0;
                }
                series.levels[band] = next;
                series.caps[band] = match cfg.peak_mode {
                    SpectrumPeakMode::Off => {
                        released[band] = false;
                        next
                    }
                    SpectrumPeakMode::Decay => {
                        released[band] = false;
                        if next >= series.caps[band] {
                            next
                        } else {
                            let decayed = (series.caps[band] - cap_decay).max(next);
                            if target < 0.001 && decayed < 0.002 {
                                0.0
                            } else {
                                decayed
                            }
                        }
                    }
                    SpectrumPeakMode::Infinite => {
                        if released[band] {
                            let mut next_cap = (series.caps[band] - cap_decay).max(next);
                            if target < 0.001 {
                                if next == 0.0 && next_cap <= 0.002 {
                                    next_cap = 0.0;
                                    released[band] = false;
                                }
                            } else if next_cap <= target + 0.002 {
                                next_cap = next_cap.max(target);
                                released[band] = false;
                            }
                            next_cap
                        } else {
                            series.caps[band].max(next)
                        }
                    }
                };
            }
        }
    }
}

/// 2× zero-padding for smaller FFT windows gives exact sinc interpolation in the frequency domain
/// with zero added sample latency, doubling bass resolution.
fn zero_padded_fft_size(fft_size: usize) -> usize {
    if fft_size <= 2048 {
        fft_size * 2
    } else {
        fft_size
    }
}

/// Monotone cubic Hermite (Fritsch-Carlson) interpolation over FFT bin magnitudes:
/// $C^1$ smooth across sub-bin bass bands with zero ringing/overshoot and exact integer-bin values.
fn interpolate_magnitude(magnitude: &[f32], pos: f32) -> f32 {
    let last = magnitude.len().saturating_sub(1);
    if last == 0 {
        return magnitude.first().copied().unwrap_or(0.0);
    }
    let pos = pos.clamp(0.0, last as f32);
    let i = (pos.floor() as usize).min(last);
    let t = pos - i as f32;
    if t <= 1.0e-6 || i == last {
        return magnitude[i];
    }
    let (y1, y2) = (magnitude[i], magnitude[i + 1]);
    let d1 = y2 - y1;
    let harmonic = |a: f32, b: f32| {
        if a * b > 0.0 {
            2.0 * a * b / (a + b)
        } else {
            0.0
        }
    };
    let m1 = if i > 0 {
        harmonic(y1 - magnitude[i - 1], d1)
    } else {
        d1
    };
    let m2 = if i + 2 <= last {
        harmonic(d1, magnitude[i + 2] - y2)
    } else {
        d1
    };
    let t2 = t * t;
    let t3 = t2 * t;
    ((2.0 * t3 - 3.0 * t2 + 1.0) * y1
        + (t3 - 2.0 * t2 + t) * m1
        + (-2.0 * t3 + 3.0 * t2) * y2
        + (t3 - t2) * m2)
        .max(0.0)
}

/// One rendered scope frame; lanes are already resampled to `max_points`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OscilloscopeFrame {
    pub channels: Vec<Vec<f32>>,
    pub correlation: f32,
}

const TRIGGER_HYSTERESIS: f32 = 0.01;

/// Zero-crossing triggered time-domain scope with persistence trails and stereo correlation.
#[derive(Debug, Default)]
pub struct OscilloscopeAnalyzer {
    trails: Vec<OscilloscopeFrame>,
    correlation: f32,
}

impl OscilloscopeAnalyzer {
    pub fn new() -> Self {
        Self::default()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "oscilloscope DSP parameters are passed explicitly without allocating a config wrapper"
    )]
    pub fn update(
        &mut self,
        channels: &[Vec<f32>],
        sample_rate: u32,
        time_window_ms: u32,
        trigger: TriggerMode,
        trail: TrailLevel,
        max_points: usize,
        active: bool,
        dt_secs: f32,
    ) {
        if !active {
            self.damp_to_silence(dt_secs);
            return;
        }
        if channels.is_empty() {
            return;
        }
        let primary = channels[0].as_slice();
        if primary.is_empty() {
            return;
        }
        let window_frames = ((u64::from(sample_rate) * u64::from(time_window_ms)) / 1000) as usize;
        let window_frames = window_frames.max(2);
        let start = trigger_start(primary, trigger)
            .unwrap_or_else(|| primary.len().saturating_sub(window_frames));
        let max_points = max_points.max(2);
        let correlation = if channels.len() >= 2 {
            let available = window_frames
                .min(channels[0].len().saturating_sub(start))
                .min(channels[1].len().saturating_sub(start));
            if available == 0 {
                0.0
            } else {
                stereo_correlation(
                    &channels[0][start..start + available],
                    &channels[1][start..start + available],
                )
            }
        } else {
            0.0
        };
        self.correlation = correlation;
        let keep = match trail {
            TrailLevel::Off => 1,
            TrailLevel::Light => 4,
            TrailLevel::Heavy => 8,
        };
        if self.trails.len() > keep {
            let drop_count = self.trails.len() - keep;
            self.trails.drain(..drop_count);
        }
        let frame = if self.trails.len() == keep {
            self.trails.rotate_left(1);
            // `keep >= 1`, so `self.trails` is non-empty.
            &mut self.trails[keep - 1]
        } else {
            self.trails.push(OscilloscopeFrame {
                channels: Vec::with_capacity(channels.len()),
                correlation: 0.0,
            });
            let last = self.trails.len() - 1;
            &mut self.trails[last]
        };
        frame.channels.resize_with(channels.len(), Vec::new);
        for (dst, block) in frame.channels.iter_mut().zip(channels) {
            resample(block, start, window_frames, max_points, dst);
        }
        frame.correlation = correlation;
    }

    /// Oldest trail frame first; the newest is last.
    pub fn trails(&self) -> &[OscilloscopeFrame] {
        &self.trails
    }

    pub fn latest_correlation(&self) -> f32 {
        self.correlation
    }

    pub fn clear(&mut self) {
        self.trails.clear();
        self.correlation = 0.0;
    }

    fn damp_to_silence(&mut self, dt_secs: f32) {
        if self.trails.is_empty() && self.correlation.abs() < 0.002 {
            self.clear();
            return;
        }
        let dt = dt_secs.max(0.0);
        let factor = (-dt / 0.045).exp();
        let mut max_abs = 0.0f32;
        for frame in &mut self.trails {
            frame.correlation *= factor;
            for lane in &mut frame.channels {
                for sample in lane {
                    *sample *= factor;
                    max_abs = max_abs.max(sample.abs());
                }
            }
        }
        self.correlation *= factor;
        if max_abs < 0.002 && self.correlation.abs() < 0.002 {
            self.clear();
        }
    }

    pub fn is_settled(&self, active: bool) -> bool {
        !active && self.trails.is_empty() && self.correlation.abs() < 0.002
    }
}

fn trigger_start(samples: &[f32], trigger: TriggerMode) -> Option<usize> {
    let sign = match trigger {
        TriggerMode::FreeRun => return None,
        TriggerMode::Rising => 1.0f32,
        TriggerMode::Falling => -1.0f32,
    };
    // Prefer a hysteresis crossing in the first half of the buffer so the window is stable.
    let search_end = (samples.len() / 2).max(2).min(samples.len());
    (1..search_end)
        .find(|&i| {
            samples[i - 1] * sign <= -TRIGGER_HYSTERESIS && samples[i] * sign >= TRIGGER_HYSTERESIS
        })
        .or_else(|| {
            (1..samples.len()).find(|&i| samples[i - 1] * sign < 0.0 && samples[i] * sign >= 0.0)
        })
}

fn resample(samples: &[f32], start: usize, frames: usize, max_points: usize, out: &mut Vec<f32>) {
    out.clear();
    if start >= samples.len() || frames == 0 || max_points == 0 {
        return;
    }
    let available = frames.min(samples.len() - start);
    if available <= max_points {
        out.extend_from_slice(&samples[start..start + available]);
        return;
    }
    let last = available - 1;
    let scale = last as f32 / (max_points - 1) as f32;
    out.reserve(max_points);
    for point in 0..max_points {
        let index = (point as f32 * scale).round() as usize;
        out.push(samples[start + index.min(last)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oscilloscope_damps_trails_and_correlation_smoothly_when_inactive() {
        let mut analyzer = OscilloscopeAnalyzer::new();
        let tone: Vec<f32> = (0..1024).map(|i| (i as f32 * 0.1).sin()).collect();
        analyzer.update(
            &[tone.clone(), tone],
            48_000,
            20,
            TriggerMode::FreeRun,
            TrailLevel::Light,
            200,
            true,
            0.016,
        );
        assert!(!analyzer.trails().is_empty());
        assert!(analyzer.latest_correlation() > 0.5);
        // First inactive frame damps smoothly without popping away in a single frame.
        analyzer.update(
            &[],
            48_000,
            20,
            TriggerMode::FreeRun,
            TrailLevel::Light,
            200,
            false,
            0.016,
        );
        assert!(!analyzer.trails().is_empty());
        assert!(!analyzer.is_settled(false));
        for _ in 0..40 {
            analyzer.update(
                &[],
                48_000,
                20,
                TriggerMode::FreeRun,
                TrailLevel::Light,
                200,
                false,
                0.016,
            );
            if analyzer.is_settled(false) {
                break;
            }
        }
        assert!(analyzer.trails().is_empty());
        assert_eq!(analyzer.latest_correlation(), 0.0);
        assert!(analyzer.is_settled(false));
    }

    #[test]
    fn spectrum_infinite_caps_settle_once_levels_decay_and_clear_resets_caps() {
        let mut analyzer = SpectrumAnalyzer::new(1024);
        let config = SpectrumConfig {
            fft_size: 1024,
            peak_mode: SpectrumPeakMode::Infinite,
            ..SpectrumConfig::default()
        };
        let tone: Vec<f32> = (0..1024).map(|i| (i as f32 * 0.25).sin()).collect();
        let lanes = [tone.clone(), tone];
        analyzer.update(&lanes, 48_000, true, 0.016, config);
        assert!(!analyzer.is_settled(false, SpectrumPeakMode::Infinite));
        for _ in 0..200 {
            analyzer.update(&[], 48_000, false, 0.05, config);
        }
        assert_eq!(analyzer.series().len(), 2);
        assert!(
            analyzer
                .series()
                .iter()
                .all(|series| series.caps.iter().any(|&cap| cap > 0.1))
        );
        assert!(analyzer.is_settled(false, SpectrumPeakMode::Infinite));
        assert!(!analyzer.is_settled(false, SpectrumPeakMode::Decay));
        analyzer.update(&lanes, 48_000, true, 0.016, config);
        analyzer.clear_peaks();
        assert!(analyzer.series().iter().all(|series| {
            series.caps.iter().all(|&cap| cap == 0.0)
                && series.levels.iter().any(|&level| level > 0.1)
        }));
        analyzer.update(&lanes, 48_000, true, 0.016, config);
        analyzer.clear();
        assert!(analyzer.series().iter().all(|series| {
            series
                .levels
                .iter()
                .chain(&series.caps)
                .all(|&value| value == 0.0)
        }));
    }

    #[test]
    fn peak_meter_infinite_hold_settles_once_bars_decay_and_clear_resets_all() {
        let mut engine = PeakMeterEngine::new(2);
        let floor = -60.0;
        engine.update(
            &[vec![1.0; 512], vec![0.95; 512]],
            true,
            0.016,
            floor,
            PeakHoldMode::Infinite,
            FalloffSpeed::Fast,
        );
        assert!(!engine.is_settled(false, floor, PeakHoldMode::Infinite));
        for _ in 0..200 {
            engine.update(
                &[],
                false,
                0.05,
                floor,
                PeakHoldMode::Infinite,
                FalloffSpeed::Fast,
            );
        }
        assert!(
            engine
                .channels()
                .iter()
                .all(|channel| channel.hold_db > -5.0)
        );
        assert!(engine.channels()[0].clipped);
        assert!(engine.is_settled(false, floor, PeakHoldMode::Infinite));
        assert!(!engine.is_settled(false, floor, PeakHoldMode::Hold1_5s));
        engine.update(
            &[vec![1.0; 512]],
            true,
            0.016,
            floor,
            PeakHoldMode::Hold1_5s,
            FalloffSpeed::Fast,
        );
        assert!(engine.hold_timers[0] > 0.0);
        engine.clear();
        assert_eq!(engine.channels(), &[silent_channel(); 2]);
        assert_eq!(engine.hold_timers, [0.0; 2]);
    }

    #[test]
    fn fft_detects_1khz_sine_peak_and_hann_amplitude() {
        let sample_rate = 48_000u32;
        let fft_size = 2048;
        let cfg = SpectrumConfig {
            fft_size,
            bands: 64,
            window: WindowKind::Hann,
            scale: FreqScale::Log,
            floor_db: -90.0,
            slope: SpectrumSlope::Flat0,
            smoothing: FalloffSpeed::Fast,
            peak_mode: SpectrumPeakMode::Off,
        };
        let mut analyzer = SpectrumAnalyzer::new(fft_size);
        let sine: Vec<f32> = (0..fft_size)
            .map(|index| (std::f32::consts::TAU * 1000.0 * index as f32 / sample_rate as f32).sin())
            .collect();
        analyzer.update(&[sine], sample_rate, true, 1.0, cfg);

        let series = &analyzer.series()[0];
        let (peak_band, peak_level) = series
            .levels
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).expect("finite levels"))
            .expect("a band");
        let centre = SpectrumAnalyzer::bin_norm_to_freq(
            (peak_band as f32 + 0.5) / cfg.bands as f32,
            sample_rate,
            FreqScale::Log,
        );
        assert!(
            (centre - 1000.0).abs() < 300.0,
            "1 kHz should land near the middle of the low bands, got {centre} Hz"
        );
        assert!(*peak_level > 0.9, "peak level {peak_level}");

        // A bin-centred full-scale sine reads 0 dBFS after Hann coherent-gain normalisation.
        let bin = 100usize;
        let frequency = bin as f32 * sample_rate as f32 / fft_size as f32;
        let aligned: Vec<f32> = (0..fft_size)
            .map(|index| {
                (std::f32::consts::TAU * frequency * index as f32 / sample_rate as f32).sin()
            })
            .collect();
        analyzer.update(&[aligned], sample_rate, true, 1.0, cfg);
        let peak = analyzer.series()[0]
            .levels
            .iter()
            .copied()
            .fold(0.0f32, f32::max);
        assert!(
            peak > 0.98,
            "Hann amplitude normalised to 0 dBFS, got {peak}"
        );
    }

    #[test]
    fn mono_mid_side_and_xy_never_nan_or_panic() {
        for channels in 1..=6 {
            let frames = 256;
            let interleaved: Vec<f32> = (0..frames * channels)
                .map(|index| (index as f32 * 0.01).sin() * 0.5)
                .collect();
            for mode in [
                ChannelMode::All,
                ChannelMode::StereoLr,
                ChannelMode::MonoMix,
                ChannelMode::MidSide,
            ] {
                let mut lanes = Vec::new();
                extract_channel_frames(&interleaved, channels, mode, &mut lanes);
                assert_eq!(
                    lanes.len(),
                    channel_labels(channels, mode).len(),
                    "one label per lane for {channels} ch {mode:?}"
                );
                for lane in &lanes {
                    assert!(lane.iter().all(|sample| sample.is_finite()));
                }
            }
        }

        // A mono source through MidSide yields a finite zero Side.
        let mono = vec![0.5f32; 64];
        let mut lanes = Vec::new();
        extract_channel_frames(&mono, 1, ChannelMode::MidSide, &mut lanes);
        assert_eq!(lanes.len(), 2);
        assert!(lanes[1].iter().all(|sample| *sample == 0.0));

        // X-Y / correlation on mono stays finite and silent.
        assert_eq!(stereo_correlation(&mono, &mono), 1.0);
        let mut scope = OscilloscopeAnalyzer::new();
        scope.update(
            &[mono],
            48_000,
            20,
            TriggerMode::Rising,
            TrailLevel::Light,
            64,
            true,
            0.016,
        );
        assert!(
            scope
                .trails()
                .iter()
                .flat_map(|frame| frame.channels.iter().flatten())
                .all(|sample| sample.is_finite())
        );
        assert!(scope.latest_correlation().is_finite());
    }

    #[test]
    fn stereo_correlation_in_phase_out_of_phase_and_orthogonal() {
        let left = vec![1.0f32, -0.5, 0.25, -0.125];
        assert!((stereo_correlation(&left, &left) - 1.0).abs() < 1.0e-6);

        let right: Vec<f32> = left.iter().map(|sample| -sample).collect();
        assert!((stereo_correlation(&left, &right) + 1.0).abs() < 1.0e-6);

        let a = [1.0f32, -1.0, 1.0, -1.0];
        let b = [1.0f32, 1.0, -1.0, -1.0];
        assert!(stereo_correlation(&a, &b).abs() < 1.0e-6);

        assert_eq!(stereo_correlation(&[], &[]), 0.0);
        assert_eq!(stereo_correlation(&[0.0; 4], &[0.0; 4]), 0.0);
    }

    #[test]
    fn peak_meter_ballistics_clip_reset_and_settle() {
        let floor_db = -60.0;
        let mut meter = PeakMeterEngine::new(1);
        meter.update(
            &[vec![1.0, -1.0, 0.5, -0.5]],
            true,
            0.01,
            floor_db,
            PeakHoldMode::Off,
            FalloffSpeed::Fast,
        );
        let state = meter.channels()[0];
        assert!(state.clipped, "a full-scale sample latches the clip flag");
        assert!(
            state.peak_db > -0.01,
            "peak at 0 dBFS, got {}",
            state.peak_db
        );
        assert!(state.rms_db < state.peak_db, "RMS sits below peak");

        meter.reset_hold_and_clip();
        assert!(!meter.channels()[0].clipped);
        assert!(!meter.is_settled(true, floor_db, PeakHoldMode::Off));

        for _ in 0..40 {
            meter.update(
                &[Vec::new()],
                false,
                0.1,
                floor_db,
                PeakHoldMode::Off,
                FalloffSpeed::Fast,
            );
        }
        assert!(
            meter.is_settled(false, floor_db, PeakHoldMode::Off),
            "peak {:?} did not settle",
            meter.channels()[0]
        );
    }

    #[test]
    fn oscilloscope_rising_trigger_stabilizes_sine_phase() {
        let sample_rate = 48_000u32;
        for offset in [0.0f32, 1.1, 2.7] {
            let frames = 2048;
            let sine: Vec<f32> = (0..frames)
                .map(|index| {
                    (std::f32::consts::TAU * 1000.0 * index as f32 / sample_rate as f32 + offset)
                        .sin()
                        * 0.8
                })
                .collect();
            let mut scope = OscilloscopeAnalyzer::new();
            scope.update(
                &[sine],
                sample_rate,
                20,
                TriggerMode::Rising,
                TrailLevel::Light,
                200,
                true,
                0.016,
            );
            let frame = scope.trails().last().expect("a frame");
            let lane = &frame.channels[0];
            assert!(
                lane[0].abs() < 0.25,
                "phase {offset}: starts at the rising crossing, got {}",
                lane[0]
            );
            assert!(
                lane[1] > lane[0],
                "phase {offset}: the trace rises after the trigger"
            );
        }
        let scope = OscilloscopeAnalyzer::new();
        assert!(scope.is_settled(false));
    }

    #[test]
    fn freq_to_note_maps_a4_and_c4() {
        assert_eq!(freq_to_note(440.0).as_deref(), Some("A4"));
        assert_eq!(freq_to_note(261.6256).as_deref(), Some("C4"));
        assert_eq!(freq_to_note(0.0), None);
        assert_eq!(freq_to_note(f32::NAN), None);
        assert_eq!(freq_to_note(-100.0), None);
    }

    #[test]
    fn log_spectrum_low_frequency_bands_interpolate_smoothly_without_flat_blocks() {
        let sample_rate = 44_100u32;
        let fft_size = 2048;
        let cfg = SpectrumConfig {
            fft_size,
            bands: 64,
            window: WindowKind::Hann,
            scale: FreqScale::Log,
            floor_db: -90.0,
            slope: SpectrumSlope::Flat0,
            smoothing: FalloffSpeed::Fast,
            peak_mode: SpectrumPeakMode::Off,
        };
        let mut analyzer = SpectrumAnalyzer::new(fft_size);
        let bass: Vec<f32> = (0..fft_size)
            .map(|i| (std::f32::consts::TAU * 55.0 * i as f32 / sample_rate as f32).sin() * 0.8)
            .collect();
        analyzer.update(&[bass], sample_rate, true, 1.0, cfg);
        let levels = &analyzer.series()[0].levels;
        // Bands 0..16 cover ~20..115 Hz. With zero-padded FFT + monotone cubic interpolation,
        // consecutive bass bars must not collapse into identical 4-bar flat blocks.
        let bass_region = &levels[..16];
        let peak_idx = bass_region
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        let peak_hz = SpectrumAnalyzer::bin_norm_to_freq(
            (peak_idx as f32 + 0.5) / cfg.bands as f32,
            sample_rate,
            FreqScale::Log,
        );
        assert!(
            (peak_hz - 55.0).abs() < 12.0,
            "55 Hz bass tone should peak near 55 Hz, got {peak_hz:.1} Hz"
        );
        let distinct_steps = bass_region
            .windows(2)
            .filter(|pair| (pair[0] - pair[1]).abs() > 0.005)
            .count();
        assert!(
            distinct_steps >= 10,
            "bass bands should vary smoothly instead of flat blocks: {bass_region:?}"
        );
    }

    #[test]
    fn spectrum_smooths_on_intermediate_frames_without_re_running_fft() {
        let sample_rate = 48_000u32;
        let fft_size = 1024;
        let cfg = SpectrumConfig {
            fft_size,
            bands: 32,
            smoothing: FalloffSpeed::Medium,
            peak_mode: SpectrumPeakMode::Decay,
            ..SpectrumConfig::default()
        };
        let mut analyzer = SpectrumAnalyzer::new(fft_size);
        let tone: Vec<f32> = (0..fft_size)
            .map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / sample_rate as f32).sin())
            .collect();
        // Frame 1: new audio arrives, level starts rising smoothly.
        analyzer.update(&[tone], sample_rate, true, 0.008, cfg);
        let peak_band = analyzer.series()[0]
            .levels
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        let level_f1 = analyzer.series()[0].levels[peak_band];
        // Frame 2: no new audio block yet (active = true, empty slice) -> must keep gliding toward target!
        analyzer.update(&[], sample_rate, true, 0.008, cfg);
        let level_f2 = analyzer.series()[0].levels[peak_band];
        assert!(
            level_f2 > level_f1,
            "intermediate display frame must continue smoothing toward target: f1={level_f1} f2={level_f2}"
        );
    }

    #[test]
    fn peak_meter_and_spectrum_release_latches_smoothly_and_relatch_on_quiet_track() {
        // Peak meter: loud 0 dB rock -> track switch to quiet -24 dB piano -> stop.
        let mut meter = PeakMeterEngine::new(2);
        let floor = -60.0;
        meter.update(
            &[vec![1.0; 256], vec![0.95; 256]],
            true,
            0.016,
            floor,
            PeakHoldMode::Infinite,
            FalloffSpeed::Medium,
        );
        assert!(meter.channels()[0].clipped);
        assert!(meter.channels()[0].hold_db > -1.0);

        // Option A track switch: release_latches clears CLIP immediately without snapping live bars
        // or the Infinite cap; both glide down smoothly and re-latch at the quiet track's -24 dB.
        meter.release_latches();
        let piano = vec![0.063_1_f32; 256]; // ~ -24 dBFS
        meter.update(
            &[piano.clone(), piano.clone()],
            true,
            0.05,
            floor,
            PeakHoldMode::Infinite,
            FalloffSpeed::Medium,
        );
        assert!(!meter.channels()[0].clipped);
        assert!(
            meter.channels()[0].peak_db > -10.0 && meter.channels()[0].hold_db > -10.0,
            "live bars and released cap must glide smoothly rather than snapping: {:?}",
            meter.channels()[0]
        );
        for _ in 0..80 {
            meter.update(
                &[piano.clone(), piano.clone()],
                true,
                0.05,
                floor,
                PeakHoldMode::Infinite,
                FalloffSpeed::Medium,
            );
        }
        assert!(
            (meter.channels()[0].hold_db - (-24.0)).abs() < 0.5,
            "released cap must land on and re-latch the quiet track: {:?}",
            meter.channels()[0]
        );
        // Once re-latched, pausing keeps the piano's -24 dB Infinite cap locked while bars fall to -∞.
        for _ in 0..100 {
            meter.update(
                &[],
                false,
                0.05,
                floor,
                PeakHoldMode::Infinite,
                FalloffSpeed::Medium,
            );
        }
        assert!(meter.is_settled(false, floor, PeakHoldMode::Infinite));
        assert!(
            meter.channels()[0].peak_db <= -119.5 && meter.channels()[0].rms_db <= -119.5,
            "settled bars must reach -∞ dBFS: {:?}",
            meter.channels()[0]
        );
        assert!(
            (meter.channels()[0].hold_db - (-24.0)).abs() < 0.5,
            "re-latched Infinite cap must hold on Pause: {:?}",
            meter.channels()[0]
        );
        // Option A stop: release_latches glides the Infinite cap down to -∞ and settles.
        meter.release_latches();
        assert!(!meter.is_settled(false, floor, PeakHoldMode::Infinite));
        for _ in 0..100 {
            meter.update(
                &[],
                false,
                0.05,
                floor,
                PeakHoldMode::Infinite,
                FalloffSpeed::Medium,
            );
        }
        assert!(meter.is_settled(false, floor, PeakHoldMode::Infinite));
        assert!(meter.channels()[0].hold_db <= -119.5);

        // Spectrum: loud 1 kHz tone -> release_latches -> quiet 1 kHz tone -> stop.
        let sample_rate = 48_000u32;
        let fft_size = 1024;
        let cfg = SpectrumConfig {
            fft_size,
            bands: 32,
            smoothing: FalloffSpeed::Medium,
            peak_mode: SpectrumPeakMode::Infinite,
            ..SpectrumConfig::default()
        };
        let mut spectrum = SpectrumAnalyzer::new(fft_size);
        let loud_tone: Vec<f32> = (0..fft_size)
            .map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / sample_rate as f32).sin() * 0.9)
            .collect();
        let quiet_tone: Vec<f32> = (0..fft_size)
            .map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / sample_rate as f32).sin() * 0.05)
            .collect();
        for _ in 0..20 {
            spectrum.update(
                std::slice::from_ref(&loud_tone),
                sample_rate,
                true,
                0.016,
                cfg,
            );
        }
        let peak_band = spectrum.series()[0]
            .caps
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        let loud_cap = spectrum.series()[0].caps[peak_band];
        assert!(loud_cap > 0.85, "loud_cap={loud_cap}");

        spectrum.release_latches();
        spectrum.update(
            std::slice::from_ref(&quiet_tone),
            sample_rate,
            true,
            0.016,
            cfg,
        );
        assert!(
            spectrum.series()[0].caps[peak_band] > 0.75,
            "released spectrum cap must glide down smoothly, not snap"
        );
        for _ in 0..80 {
            spectrum.update(
                std::slice::from_ref(&quiet_tone),
                sample_rate,
                true,
                0.05,
                cfg,
            );
        }
        let quiet_cap = spectrum.series()[0].caps[peak_band];
        assert!(
            quiet_cap > 0.4 && quiet_cap < loud_cap - 0.15,
            "released cap must settle and re-latch onto quiet track: quiet={quiet_cap} loud={loud_cap}"
        );
        // Stop with release_latches glides everything to 0.0 and settles.
        spectrum.release_latches();
        assert!(!spectrum.is_settled(false, SpectrumPeakMode::Infinite));
        for _ in 0..100 {
            spectrum.update(&[], sample_rate, false, 0.05, cfg);
        }
        assert!(spectrum.is_settled(false, SpectrumPeakMode::Infinite));
        assert_eq!(spectrum.series()[0].caps[peak_band], 0.0);
    }

    #[test]
    fn fft_plan_and_fast_log2_and_spectrum_match_reference() {
        // 1. FftPlan radix-2/4 matches radix-2 reference across every power-of-two size.
        for &n in &[2usize, 4, 8, 16, 32, 64, 128, 512, 2048, 4096, 8192] {
            let mut ref_re: Vec<f32> = (0..n).map(|i| ((i as f32) * 0.37).sin()).collect();
            let mut ref_im: Vec<f32> = (0..n).map(|i| ((i as f32) * 0.53).cos()).collect();
            let mut got_re = ref_re.clone();
            let mut got_im = ref_im.clone();
            fft_in_place(&mut ref_re, &mut ref_im);
            FftPlan::new(n).transform(&mut got_re, &mut got_im);
            let max_err = ref_re
                .iter()
                .zip(&got_re)
                .chain(ref_im.iter().zip(&got_im))
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            let tol = (n as f32).sqrt() * 2e-5;
            assert!(
                max_err <= tol,
                "FftPlan({n}) diverged from fft_in_place: max_err={max_err} > {tol}"
            );
        }

        // 2. fast_log2_f32 stays within 1e-5 across [1e-30, 1e30] (bounded by f32 ULP at exp=-100).
        let mut max_log_err = 0.0f32;
        for step in -300..=300 {
            let x = 10.0f32.powf(step as f32 * 0.1);
            max_log_err = max_log_err.max((fast_log2_f32(x) - x.log2()).abs());
        }
        assert!(max_log_err < 1e-5, "fast_log2_f32 max_err={max_log_err}");

        // 3. Multi-channel SpectrumAnalyzer (paired complex FFT + odd mono RFFT) matches
        //    independent single-channel runs across 1, 2, 3, and 4 channels.
        let sample_rate = 48_000u32;
        let signals: Vec<Vec<f32>> = [330.0f32, 1_000.0, 4_200.0, 9_500.0]
            .into_iter()
            .map(|hz| {
                (0..4096)
                    .map(|i| {
                        (std::f32::consts::TAU * hz * i as f32 / sample_rate as f32).sin() * 0.5
                    })
                    .collect()
            })
            .collect();
        let cfg = SpectrumConfig {
            fft_size: 2048,
            bands: 64,
            window: WindowKind::Hann,
            scale: FreqScale::Log,
            floor_db: -90.0,
            slope: SpectrumSlope::Pink3,
            smoothing: FalloffSpeed::Fast,
            peak_mode: SpectrumPeakMode::Decay,
        };
        let mut multi = SpectrumAnalyzer::new(cfg.fft_size);
        multi.update(&signals, sample_rate, true, 0.25, cfg);
        for (ch, sig) in signals.iter().enumerate() {
            let mut single = SpectrumAnalyzer::new(cfg.fft_size);
            single.update(std::slice::from_ref(sig), sample_rate, true, 0.25, cfg);
            let max_diff = multi.series()[ch]
                .levels
                .iter()
                .zip(&single.series()[0].levels)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(
                max_diff < 2e-4,
                "paired vs single RFFT channel {ch} diverged: max_diff={max_diff}"
            );
        }
    }
}
