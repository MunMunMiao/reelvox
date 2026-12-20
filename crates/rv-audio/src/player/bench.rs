//! A decoder followed by the callback's 64-bit `f64` DSP stage, pulled on one thread: the
//! reference that voice output is compared with in tests, and the DSP throughput benchmark.

use std::num::{NonZeroU16, NonZeroU32};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use rv_dsp::{BiquadEqBank, EqBand};

use super::render::DspStage;
use super::sources::BlockSource;
use super::telemetry::GLOBAL_NATIVE_FRAMES_PROCESSED;

/// In-memory `f64` [`BlockSource`] used by benchmarks and tests.
pub(super) struct SliceBlockSource {
    samples: Vec<f64>,
    pos: usize,
    channels: NonZeroU16,
    sample_rate: NonZeroU32,
}

impl SliceBlockSource {
    pub(super) fn new(channels: NonZeroU16, sample_rate: NonZeroU32, samples: Vec<f64>) -> Self {
        Self {
            samples,
            pos: 0,
            channels,
            sample_rate,
        }
    }
}

impl BlockSource for SliceBlockSource {
    fn channels(&self) -> NonZeroU16 {
        self.channels
    }

    fn sample_rate(&self) -> NonZeroU32 {
        self.sample_rate
    }

    fn read_block(&mut self, dst: &mut [f64]) -> usize {
        let ch = usize::from(self.channels.get());
        let avail = self.samples.len().saturating_sub(self.pos);
        let take = ((avail.min(dst.len())) / ch) * ch;
        if take > 0 {
            dst[..take].copy_from_slice(&self.samples[self.pos..self.pos + take]);
            self.pos += take;
        }
        take
    }
}

/// `inner` through a 64-bit [`DspStage`], read sample by sample or in blocks.
pub(super) struct NativeDspSource<S> {
    inner: S,
    pub(super) stage: DspStage,
    frames_counter: Option<Arc<AtomicU64>>,
    eof: bool,
    channels: NonZeroU16,
    sample_rate: NonZeroU32,
}

impl<S: BlockSource> NativeDspSource<S> {
    pub(super) fn new(
        inner: S,
        eq: BiquadEqBank,
        preamp: Option<f64>,
        limit_peaks: bool,
        rms: Arc<AtomicU64>,
        frames_counter: Option<Arc<AtomicU64>>,
        channels: NonZeroU16,
        sample_rate: NonZeroU32,
    ) -> Self {
        Self {
            inner,
            stage: DspStage::new(eq, preamp, limit_peaks, rms, usize::from(channels.get())),
            frames_counter,
            eof: false,
            channels,
            sample_rate,
        }
    }

    fn refill(&mut self) -> bool {
        if self.eof {
            return false;
        }
        let channels = self.stage.channels();
        let count = self.inner.read_block(self.stage.input());
        if count == 0 {
            self.eof = true;
            return false;
        }
        let aligned = (count / channels) * channels;
        if aligned == 0 {
            self.eof = true;
            return false;
        }
        self.stage.commit(aligned);
        if let Some(counter) = &self.frames_counter {
            let frames = (aligned / channels) as u64;
            counter.fetch_add(frames, Ordering::Relaxed);
            GLOBAL_NATIVE_FRAMES_PROCESSED.fetch_add(frames, Ordering::Relaxed);
        }
        true
    }
}

impl<S: BlockSource> Iterator for NativeDspSource<S> {
    type Item = f64;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.stage.is_drained() && !self.refill() {
            return None;
        }
        let sample = self.stage.pending()[0];
        self.stage.consume(1);
        Some(sample)
    }
}

impl<S: BlockSource> BlockSource for NativeDspSource<S> {
    fn channels(&self) -> NonZeroU16 {
        self.channels
    }

    fn sample_rate(&self) -> NonZeroU32 {
        self.sample_rate
    }

    fn read_block(&mut self, dst: &mut [f64]) -> usize {
        let channels = self.stage.channels();
        let capacity = (dst.len() / channels) * channels;
        let mut written = 0_usize;
        while written < capacity {
            if self.stage.is_drained() && !self.refill() {
                break;
            }
            let pending = self.stage.pending();
            let take = (capacity - written).min(pending.len());
            dst[written..written + take].copy_from_slice(&pending[..take]);
            self.stage.consume(take);
            written += take;
        }
        written
    }
}

/// Benchmarks `NativeDspSource` end-to-end 64-bit `f64` sample throughput (`MSPS`) across:
/// `(legacy_per_frame_msps, native_iter_next_msps, native_block_eq_msps, native_block_bypass_msps)`.
#[doc(hidden)]
pub fn bench_native_dsp_source_msps(frames: usize, bands: &[EqBand]) -> (f64, f64, f64, f64) {
    let frames = frames.max(512);
    let total_samples = frames * 2;
    let mut pcm = Vec::with_capacity(total_samples);
    for frame in 0..frames {
        let x = frame as f64 * 0.017;
        pcm.push((x.sin() * 0.5).clamp(-1.0, 1.0));
        pcm.push(((x * 1.7).cos() * 0.5).clamp(-1.0, 1.0));
    }
    let scale = 0.891_250_9_f64;
    let preamp = Some(scale);
    let sample_rate = NonZeroU32::new(48_000).expect("non-zero sr");
    let channels = NonZeroU16::new(2).expect("non-zero ch");

    // 1. Per-frame reference path (sample-by-sample + process_block_f64 on 1 frame).
    let mut legacy_eq = BiquadEqBank::new(f64::from(sample_rate.get()), 2, bands).expect("eq");
    let legacy_rms = Arc::new(AtomicU64::new(0));
    let legacy_frames = Arc::new(AtomicU64::new(0));
    let t0 = Instant::now();
    let mut sum_sq = 0.0_f64;
    let mut acc = 0.0_f64;
    let mut frame_in_blk = 0_usize;
    for pair_in in pcm.as_chunks::<2>().0 {
        let mut pair = [pair_in[0] * scale, pair_in[1] * scale];
        legacy_eq.process_block_f64(&mut pair);
        let ol = pair[0].clamp(-1.0, 1.0);
        let or = pair[1].clamp(-1.0, 1.0);
        acc += ol * ol + or * or;
        frame_in_blk += 1;
        legacy_frames.fetch_add(1, Ordering::Relaxed);
        if frame_in_blk == 512 {
            let rms = (acc / 1024.0).sqrt();
            legacy_rms.store(rms.to_bits(), Ordering::Relaxed);
            acc = 0.0;
            frame_in_blk = 0;
        }
        sum_sq += ol + or;
    }
    let legacy_msps = (total_samples as f64 / t0.elapsed().as_secs_f64().max(1e-9)) / 1e6;
    std::hint::black_box((sum_sq, legacy_rms.load(Ordering::Relaxed)));

    // 2. Vectorized NativeDspSource pulled via Iterator::next (inline block refill).
    let iter_buf = SliceBlockSource::new(channels, sample_rate, pcm.clone());
    let mut dsp_iter = NativeDspSource::new(
        iter_buf,
        BiquadEqBank::new(f64::from(sample_rate.get()), 2, bands).expect("eq"),
        preamp,
        true,
        Arc::new(AtomicU64::new(0)),
        Some(Arc::new(AtomicU64::new(0))),
        channels,
        sample_rate,
    );
    let t1 = Instant::now();
    let mut iter_acc = 0.0_f64;
    for sample in &mut dsp_iter {
        iter_acc += sample;
    }
    let iter_msps = (total_samples as f64 / t1.elapsed().as_secs_f64().max(1e-9)) / 1e6;
    std::hint::black_box(iter_acc);

    // 3. Vectorized NativeDspSource pulled via BlockSource::read_block (512-frame pipeline).
    let blk_buf = SliceBlockSource::new(channels, sample_rate, pcm.clone());
    let mut dsp_blk = NativeDspSource::new(
        blk_buf,
        BiquadEqBank::new(f64::from(sample_rate.get()), 2, bands).expect("eq"),
        preamp,
        true,
        Arc::new(AtomicU64::new(0)),
        Some(Arc::new(AtomicU64::new(0))),
        channels,
        sample_rate,
    );
    let mut out = [0.0_f64; 1024];
    let t2 = Instant::now();
    let mut blk_acc = 0.0_f64;
    loop {
        let n = dsp_blk.read_block(&mut out);
        if n == 0 {
            break;
        }
        blk_acc += out[0] + out[n - 1];
    }
    let blk_eq_msps = (total_samples as f64 / t2.elapsed().as_secs_f64().max(1e-9)) / 1e6;
    std::hint::black_box(blk_acc);

    // 4. Vectorized NativeDspSource with bypassed EQ pulled via BlockSource::read_block.
    let byp_buf = SliceBlockSource::new(channels, sample_rate, pcm);
    let flat_bands: Vec<EqBand> = bands
        .iter()
        .map(|b| EqBand {
            freq_hz: b.freq_hz,
            gain_db: 0.0,
            q: b.q,
        })
        .collect();
    let mut dsp_byp = NativeDspSource::new(
        byp_buf,
        BiquadEqBank::new(f64::from(sample_rate.get()), 2, &flat_bands).expect("eq"),
        preamp,
        true,
        Arc::new(AtomicU64::new(0)),
        Some(Arc::new(AtomicU64::new(0))),
        channels,
        sample_rate,
    );
    let t3 = Instant::now();
    let mut byp_acc = 0.0_f64;
    loop {
        let n = dsp_byp.read_block(&mut out);
        if n == 0 {
            break;
        }
        byp_acc += out[0] + out[n - 1];
    }
    let blk_byp_msps = (total_samples as f64 / t3.elapsed().as_secs_f64().max(1e-9)) / 1e6;
    std::hint::black_box(byp_acc);

    (legacy_msps, iter_msps, blk_eq_msps, blk_byp_msps)
}
