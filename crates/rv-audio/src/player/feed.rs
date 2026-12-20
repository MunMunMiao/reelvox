//! Feeding voices: the per-voice `rv-audio-feed` thread that decodes into the voice's `f64` ring.
//!
//! The output thread builds a voice's pipeline (`rv-codec` decoder, `f64` conversion,
//! `ChannelMixer`, optional feeder `DspNodeChain`, `MasteringResampler`), prefills its ring, and
//! hands the pipeline and the ring's producer to a [`VoiceFeeder`]. The feeder's thread keeps the
//! ring full, compiles EQ / callback `DspNodeChain` plans off-RT when settings change, frees
//! retired rings and retired `Box<DspNodeChain>` allocations that the callback handed back, and
//! notifies the output engine via `Cmd::FeederReachedEof` when the decoder hits EOF while frames
//! remain buffered.
//!
//! Tests run the same [`FeedState`] synchronously through [`InlineFeeds`] instead of a thread.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, PushError, RingBuffer};
use rv_codec::DecodeCancelToken;
use rv_dsp::{DspNodeChain, EqBand, EqPlan};

use super::dsp_chain::{
    CallbackDspPlan, SharedDspMeters, SharedDspState, SharedTrackLoudness,
    compile_callback_dsp_plan,
};
use super::render::{
    PlaybackControl, RawRingReader, RawRingSwap, RawVoiceRings, RingReader, RingSwap, SwapGain,
    VoiceRings,
};
use super::sources::{BlockSource, RawBlockSource};
use super::telemetry::GLOBAL_NATIVE_FRAMES_PROCESSED;
use super::{Cmd, lock_mutex};

/// Audio each voice buffers ahead of the callback. Covers disk wakeups, FFmpeg pipe hiccups,
/// and OS scheduling jitter without adding pause/seek/track-switch latency.
pub(super) const RING_SECONDS: f64 = 0.50;

/// The feeder tops the ring up this often while it plays (an eighth of the ring).
const FEED_PERIOD: Duration = Duration::from_millis(31);

/// Samples decoded per pipeline read.
const FEED_BLOCK_SAMPLES: usize = 4096;

/// Ring capacity in `f64` samples (or `u32` raw words) for `RING_SECONDS` of audio in this format.
pub(super) fn ring_capacity(channels: usize, sample_rate: u32) -> usize {
    let channels = channels.max(1);
    let frames = (f64::from(sample_rate) * RING_SECONDS).ceil() as usize;
    frames.max(FEED_BLOCK_SAMPLES / channels) * channels
}

/// Decodes `BitPerfectRaw` hardware words + parallel read-only `f32` tap preview.
pub(in crate::player) struct RawDecodeJob {
    source: Box<dyn RawBlockSource>,
    words_ring: Producer<u32>,
    tap_ring: Producer<f32>,
    word_scratch: Vec<u32>,
    tap_scratch: Vec<f32>,
    channels: usize,
    tap_channels: usize,
}

impl RawDecodeJob {
    pub(in crate::player) fn new(source: Box<dyn RawBlockSource>) -> (Self, RawRingReader) {
        let channels = usize::from(source.channels().get()).max(1);
        let tap_channels = usize::from(source.tap_channels().get()).max(1);
        let hw_sr = source.sample_rate().get();
        let tap_sr = source.tap_sample_rate().get();
        let word_cap = ring_capacity(channels, hw_sr);
        let tap_cap = ring_capacity(tap_channels, tap_sr).saturating_mul(2);
        let (words_ring, words_rx) = RingBuffer::new(word_cap);
        let (tap_ring, tap_rx) = RingBuffer::new(tap_cap);
        let word_scratch_len = ((FEED_BLOCK_SAMPLES / channels).max(1)) * channels;
        let tap_scratch_len = ((FEED_BLOCK_SAMPLES / tap_channels).max(1)) * tap_channels * 2;
        (
            Self {
                source,
                words_ring,
                tap_ring,
                word_scratch: vec![0_u32; word_scratch_len],
                tap_scratch: vec![0.0_f32; tap_scratch_len],
                channels,
                tap_channels,
            },
            RawRingReader::new(words_rx, Some(tap_rx)),
        )
    }

    pub(in crate::player) fn fill(&mut self, frames: &FrameCounter) -> Fill {
        let channels = self.channels;
        let tap_ch = self.tap_channels;
        loop {
            let free_words = (self.words_ring.slots() / channels) * channels;
            let wanted_words = free_words.min(self.word_scratch.len());
            if wanted_words == 0 {
                return Fill::Full;
            }
            let free_tap = (self.tap_ring.slots() / tap_ch) * tap_ch;
            let wanted_tap = free_tap.min(self.tap_scratch.len());
            let res = self.source.read_raw_block(
                &mut self.word_scratch[..wanted_words],
                &mut self.tap_scratch[..wanted_tap],
            );
            let words_read = (res.words_written / channels) * channels;
            let tap_read = (res.tap_samples_written / tap_ch) * tap_ch;
            if tap_read > 0 && free_tap > 0 {
                let _ = self
                    .tap_ring
                    .push_partial_slice(&self.tap_scratch[..tap_read.min(free_tap)]);
            }
            if words_read == 0 {
                return Fill::Ended;
            }
            let (pushed, _) = self
                .words_ring
                .push_partial_slice(&self.word_scratch[..words_read]);
            frames.add((pushed.len() / channels) as u64);
        }
    }
}

/// The EQ bands every voice follows. Writers swap the band list under the lock and bump the
/// version; feeders compile coefficients for their own rate. The callback never touches this.
#[derive(Default)]
pub(super) struct SharedEqState {
    pub(super) version: AtomicU64,
    pub(super) bands: Mutex<Arc<[EqBand]>>,
}

impl SharedEqState {
    pub(super) fn publish(&self, bands: Arc<[EqBand]>) {
        *lock_mutex(&self.bands) = bands;
        self.version.fetch_add(1, Ordering::Release);
    }

    /// The current bands and the version they belong to (possibly newer bands, never older).
    pub(super) fn snapshot(&self) -> (Arc<[EqBand]>, u64) {
        let version = self.version.load(Ordering::Acquire);
        (Arc::clone(&lock_mutex(&self.bands)), version)
    }
}

/// Where decoded frames are counted.
#[derive(Clone)]
pub(super) struct FrameCounter {
    pub(super) player: Arc<AtomicU64>,
    pub(super) native: bool,
}

impl FrameCounter {
    fn add(&self, frames: u64) {
        self.player.fetch_add(frames, Ordering::Relaxed);
        if self.native {
            GLOBAL_NATIVE_FRAMES_PROCESSED.fetch_add(frames, Ordering::Relaxed);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fill {
    /// The ring is full; the track continues.
    Full,
    /// The pipeline ended; every sample is in the ring.
    Ended,
}

/// A pipeline and the producer of the `f64` ring (plus optional paired `f32` `PreDsp` tap ring)
/// it fills.
pub(super) struct DecodeJob {
    source: Box<dyn BlockSource>,
    ring: Producer<f64>,
    pre_dsp_ring: Option<Producer<f32>>,
    scratch: Vec<f64>,
    pre_dsp_scratch: Vec<f32>,
    channels: usize,
}

impl DecodeJob {
    /// A new `f64` ring for `source`, sized for its format.
    pub(super) fn new(source: Box<dyn BlockSource>) -> (Self, RingReader) {
        let channels = usize::from(source.channels().get()).max(1);
        let capacity = ring_capacity(channels, source.sample_rate().get());
        let (ring, reader) = RingBuffer::new(capacity);
        let scratch_len = ((FEED_BLOCK_SAMPLES / channels).max(1)) * channels;
        let (pre_dsp_ring, pre_dsp_reader, pre_dsp_scratch) = if source.has_pre_dsp_tap() {
            let (tx, rx) = RingBuffer::new(capacity);
            (Some(tx), Some(rx), vec![0.0_f32; scratch_len])
        } else {
            (None, None, Vec::new())
        };
        (
            Self {
                source,
                ring,
                pre_dsp_ring,
                scratch: vec![0.0; scratch_len],
                pre_dsp_scratch,
                channels,
            },
            RingReader::with_pre_dsp(reader, pre_dsp_reader),
        )
    }

    /// Decodes into the ring until it is full or the pipeline ends.
    pub(super) fn fill(&mut self, frames: &FrameCounter) -> Fill {
        let channels = self.channels;
        loop {
            let free_pcm = (self.ring.slots() / channels) * channels;
            let free = match &self.pre_dsp_ring {
                Some(pre_tx) => free_pcm.min((pre_tx.slots() / channels) * channels),
                None => free_pcm,
            };
            let wanted = free.min(self.scratch.len());
            if wanted == 0 {
                return Fill::Full;
            }
            let read = if self.pre_dsp_ring.is_some() {
                self.source.read_block_with_pre_dsp(
                    &mut self.scratch[..wanted],
                    &mut self.pre_dsp_scratch[..wanted],
                )
            } else {
                self.source.read_block(&mut self.scratch[..wanted])
            };
            let read = (read / channels) * channels;
            if read == 0 {
                return Fill::Ended;
            }
            let (pushed, _) = self.ring.push_partial_slice(&self.scratch[..read]);
            let pushed_len = pushed.len();
            if let Some(pre_tx) = &mut self.pre_dsp_ring
                && pushed_len > 0
            {
                let _ = pre_tx.push_partial_slice(&self.pre_dsp_scratch[..pushed_len]);
            }
            frames.add((pushed_len / channels) as u64);
        }
    }
}

/// Compiles EQ coefficients for one voice and hands them to its callback.
struct EqFeed {
    shared: Arc<SharedEqState>,
    seen: u64,
    sample_rate: f64,
    plans: Producer<EqPlan>,
    pending: Option<EqPlan>,
}

impl EqFeed {
    fn publish(&mut self) {
        let latest = self.shared.version.load(Ordering::Acquire);
        if latest != self.seen {
            self.seen = latest;
            let (bands, _) = self.shared.snapshot();
            // Bands this voice cannot apply at its rate keep the current EQ, as before.
            if let Ok(plan) = EqPlan::compile(self.sample_rate, &bands) {
                self.pending = Some(plan);
            }
        }
        if let Some(plan) = self.pending.take()
            && let Err(PushError::Full(plan)) = self.plans.push(plan)
        {
            self.pending = Some(plan);
        }
    }
}

/// Compiles callback-stage [`CallbackDspPlan`]s for one voice, hands them to its callback, and
/// frees retired `Box<DspNodeChain>` instances off-RT.
struct DspFeed {
    shared: Arc<SharedDspState>,
    seen_dsp: u64,
    loudness: Arc<SharedTrackLoudness>,
    seen_loudness: u64,
    meters: Arc<SharedDspMeters>,
    dsp_suppressed: Arc<AtomicBool>,
    channels: usize,
    sample_rate: u32,
    plans: Producer<CallbackDspPlan>,
    retired_chains: Consumer<Box<DspNodeChain>>,
    pending: Option<CallbackDspPlan>,
}

impl DspFeed {
    fn drain_retired(&mut self) {
        while let Ok(old_chain) = self.retired_chains.pop() {
            drop(old_chain);
        }
    }

    fn publish(&mut self) {
        self.drain_retired();
        let latest_dsp = self.shared.version();
        let latest_loudness = self.loudness.version.load(Ordering::Acquire);
        if latest_dsp != self.seen_dsp || latest_loudness != self.seen_loudness {
            let (ws, dsp_ver) = self.shared.snapshot();
            let (l_meta, l_ver) = self.loudness.snapshot();
            self.seen_dsp = dsp_ver;
            self.seen_loudness = l_ver;
            if self.dsp_suppressed.load(Ordering::Acquire) {
                self.meters.clear();
                self.pending = Some(CallbackDspPlan::bypass());
            } else if let Ok(plan) =
                compile_callback_dsp_plan(&ws, self.channels, self.sample_rate, &l_meta)
            {
                if plan.workspace_active {
                    self.meters.configure_from_nodes(&ws);
                } else if !ws.enabled || !ws.has_active_nodes() {
                    self.meters.clear();
                }
                self.pending = Some(plan);
            }
        }
        if let Some(plan) = self.pending.take()
            && let Err(PushError::Full(plan)) = self.plans.push(plan)
        {
            self.pending = Some(plan);
        }
    }
}

enum ActiveJob {
    Float64(Box<DecodeJob>),
    Raw(Box<RawDecodeJob>),
}

enum RetiredRingConsumer {
    Float64(Consumer<RingReader>),
    Raw(Consumer<RawRingReader>),
}

enum FeedMsg {
    /// A seek replaced the ring: decode into the new one (`None` when it already ended).
    Replace {
        job: Option<ActiveJob>,
        generation: u64,
    },
    /// Something the feeder reacts to changed (resume, EQ bands, DSP workspace): run a pass now.
    Wake,
}

/// Everything a voice's feeder owns. One [`Self::step`] is one pass; the thread repeats it.
pub(super) struct FeedState {
    control: Arc<PlaybackControl>,
    job: Option<ActiveJob>,
    rx: Receiver<FeedMsg>,
    eq: Option<EqFeed>,
    dsp: Option<DspFeed>,
    retired_rings: RetiredRingConsumer,
    frames: FrameCounter,
    cmd_tx: Option<Sender<Cmd>>,
    generation: u64,
}

impl FeedState {
    fn apply(&mut self, msg: FeedMsg) {
        match msg {
            FeedMsg::Replace { job, generation } => {
                self.generation = generation;
                self.control
                    .feeder_eof
                    .store(job.is_none(), Ordering::Release);
                self.job = job;
            }
            FeedMsg::Wake => {}
        }
    }

    /// One pass: apply queued messages, free rings and retired `DspNodeChain`s the callback handed
    /// back, publish EQ/DSP plans if changed, and top the ring up. `false` once the engine dropped
    /// the [`VoiceFeeder`].
    pub(super) fn step(&mut self) -> bool {
        loop {
            match self.rx.try_recv() {
                Ok(msg) => self.apply(msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
        match &mut self.retired_rings {
            RetiredRingConsumer::Float64(rx) => {
                while let Ok(ring) = rx.pop() {
                    drop(ring);
                }
            }
            RetiredRingConsumer::Raw(rx) => {
                while let Ok(ring) = rx.pop() {
                    drop(ring);
                }
            }
        }
        if let Some(eq) = &mut self.eq {
            eq.publish();
        }
        if let Some(dsp) = &mut self.dsp {
            dsp.publish();
        }
        let ended = match &mut self.job {
            Some(ActiveJob::Float64(job)) => job.fill(&self.frames) == Fill::Ended,
            Some(ActiveJob::Raw(job)) => job.fill(&self.frames) == Fill::Ended,
            None => false,
        };
        if ended {
            // Dropping the producer tells the callback the track ends after these samples.
            self.job = None;
            self.control.feeder_eof.store(true, Ordering::Release);
            if let Some(tx) = &self.cmd_tx {
                let _ = tx.send(Cmd::FeederReachedEof {
                    generation: self.generation,
                });
            }
        }
        true
    }

    fn run(mut self) {
        while self.step() {
            // Paused, or decoded to the end: nothing to do until a message arrives.
            let idle = self.job.is_none() || self.control.paused.load(Ordering::Acquire);
            let msg = if idle {
                match self.rx.recv() {
                    Ok(msg) => msg,
                    Err(_) => return,
                }
            } else {
                match self.rx.recv_timeout(FEED_PERIOD) {
                    Ok(msg) => msg,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            };
            self.apply(msg);
        }
        if let Some(dsp) = &mut self.dsp {
            dsp.drain_retired();
        }
    }
}

/// How feeders run: a thread each in production, synchronous passes in tests.
#[derive(Clone)]
pub(super) enum FeedMode {
    Threaded(Sender<Cmd>),
    #[cfg(test)]
    Inline(InlineFeeds),
}

/// Feeders of a test engine. The simulated device calls [`InlineFeeds::pump`] before each
/// period, which makes decoding deterministic.
#[cfg(test)]
#[derive(Clone, Default)]
pub(super) struct InlineFeeds(Arc<Mutex<Vec<Arc<Mutex<FeedState>>>>>);

#[cfg(test)]
impl InlineFeeds {
    pub(super) fn pump(&self) {
        let feeds = lock_mutex(&self.0).clone();
        for feed in feeds {
            lock_mutex(&feed).step();
        }
    }

    fn register(&self, feed: Arc<Mutex<FeedState>>) {
        lock_mutex(&self.0).push(feed);
    }

    fn unregister(&self, feed: &Arc<Mutex<FeedState>>) {
        lock_mutex(&self.0).retain(|other| !Arc::ptr_eq(other, feed));
    }
}

enum FeedDriver {
    Thread(Option<JoinHandle<()>>),
    #[cfg(test)]
    Inline {
        feeds: InlineFeeds,
        state: Arc<Mutex<FeedState>>,
    },
}

enum SwapProducer {
    Float64(Producer<RingSwap>),
    Raw(Producer<RawRingSwap>),
}

/// The output thread's handle on a voice's feeder. Dropping it stops the feeder.
pub(super) struct VoiceFeeder {
    control: Arc<PlaybackControl>,
    tx: Option<Sender<FeedMsg>>,
    swaps: SwapProducer,
    frames: FrameCounter,
    /// Cancelled before joining, so a feeder blocked on the FFmpeg stream returns.
    cancel: Option<DecodeCancelToken>,
    driver: FeedDriver,
}

/// What a new `Float64Pcm` feeder starts with.
pub(super) struct FeedSetup {
    pub(super) control: Arc<PlaybackControl>,
    /// `None` when the pipeline already ended while prefilling.
    pub(super) job: Option<Box<DecodeJob>>,
    pub(super) rings: VoiceRings,
    pub(super) eq_state: Arc<SharedEqState>,
    pub(super) eq_version: u64,
    pub(super) dsp_state: Arc<SharedDspState>,
    pub(super) dsp_version: u64,
    pub(super) dsp_meters: Arc<SharedDspMeters>,
    pub(super) dsp_suppressed: Arc<AtomicBool>,
    pub(super) track_loudness: Arc<SharedTrackLoudness>,
    pub(super) loudness_version: u64,
    pub(super) frames: FrameCounter,
    pub(super) cancel: Option<DecodeCancelToken>,
    pub(super) generation: u64,
}

/// What a new `BitPerfectRaw` feeder starts with.
pub(in crate::player) struct RawFeedSetup {
    pub(in crate::player) control: Arc<PlaybackControl>,
    pub(in crate::player) job: Option<Box<RawDecodeJob>>,
    pub(in crate::player) rings: RawVoiceRings,
    pub(in crate::player) frames: FrameCounter,
    pub(in crate::player) cancel: Option<DecodeCancelToken>,
    pub(in crate::player) generation: u64,
}

impl VoiceFeeder {
    pub(super) fn start(setup: FeedSetup, mode: &FeedMode) -> Self {
        let (tx, rx) = mpsc::channel();
        let channels = usize::from(setup.control.channels.get());
        let sample_rate_u32 = setup.control.sample_rate.get();
        let sample_rate = f64::from(sample_rate_u32);
        let cmd_tx = match mode {
            FeedMode::Threaded(cmd_tx) => Some(cmd_tx.clone()),
            #[cfg(test)]
            FeedMode::Inline(_) => None,
        };
        let state = FeedState {
            control: Arc::clone(&setup.control),
            job: setup.job.map(ActiveJob::Float64),
            rx,
            eq: Some(EqFeed {
                shared: setup.eq_state,
                seen: setup.eq_version,
                sample_rate,
                plans: setup.rings.eq_plans,
                pending: None,
            }),
            dsp: Some(DspFeed {
                shared: setup.dsp_state,
                seen_dsp: setup.dsp_version,
                loudness: setup.track_loudness,
                seen_loudness: setup.loudness_version,
                meters: setup.dsp_meters,
                dsp_suppressed: setup.dsp_suppressed,
                channels,
                sample_rate: sample_rate_u32,
                plans: setup.rings.dsp_plans,
                retired_chains: setup.rings.retired_dsp_chains,
                pending: None,
            }),
            retired_rings: RetiredRingConsumer::Float64(setup.rings.retired_rings),
            frames: setup.frames.clone(),
            cmd_tx,
            generation: setup.generation,
        };
        let driver = match mode {
            FeedMode::Threaded(_) => FeedDriver::Thread(
                thread::Builder::new()
                    .name("rv-audio-feed".to_owned())
                    .spawn(move || state.run())
                    .ok(),
            ),
            #[cfg(test)]
            FeedMode::Inline(feeds) => {
                let state = Arc::new(Mutex::new(state));
                feeds.register(Arc::clone(&state));
                FeedDriver::Inline {
                    feeds: feeds.clone(),
                    state,
                }
            }
        };
        Self {
            control: setup.control,
            tx: Some(tx),
            swaps: SwapProducer::Float64(setup.rings.swaps),
            frames: setup.frames,
            cancel: setup.cancel,
            driver,
        }
    }

    pub(in crate::player) fn start_raw(setup: RawFeedSetup, mode: &FeedMode) -> Self {
        let (tx, rx) = mpsc::channel();
        let cmd_tx = match mode {
            FeedMode::Threaded(cmd_tx) => Some(cmd_tx.clone()),
            #[cfg(test)]
            FeedMode::Inline(_) => None,
        };
        let state = FeedState {
            control: Arc::clone(&setup.control),
            job: setup.job.map(ActiveJob::Raw),
            rx,
            eq: None,
            dsp: None,
            retired_rings: RetiredRingConsumer::Raw(setup.rings.retired_rings),
            frames: setup.frames.clone(),
            cmd_tx,
            generation: setup.generation,
        };
        let driver = match mode {
            FeedMode::Threaded(_) => FeedDriver::Thread(
                thread::Builder::new()
                    .name("rv-audio-feed".to_owned())
                    .spawn(move || state.run())
                    .ok(),
            ),
            #[cfg(test)]
            FeedMode::Inline(feeds) => {
                let state = Arc::new(Mutex::new(state));
                feeds.register(Arc::clone(&state));
                FeedDriver::Inline {
                    feeds: feeds.clone(),
                    state,
                }
            }
        };
        Self {
            control: setup.control,
            tx: Some(tx),
            swaps: SwapProducer::Raw(setup.rings.swaps),
            frames: setup.frames,
            cancel: setup.cancel,
            driver,
        }
    }

    fn send(&self, msg: FeedMsg) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(msg);
        }
    }

    /// Runs a feeding pass soon: after a resume, or when the EQ bands / DSP workspace changed.
    pub(super) fn wake(&self) {
        self.send(FeedMsg::Wake);
    }

    /// Seeks or swaps pipeline in place: `source` must already be positioned at `start_frame`. Its
    /// ring is prefilled here, then handed to the callback and the feeder.
    pub(super) fn swap_in(
        &mut self,
        source: Box<dyn BlockSource>,
        start_frame: u64,
        effective_tempo: f64,
        gain: SwapGain,
        player_generation: u64,
    ) -> bool {
        let SwapProducer::Float64(swaps) = &mut self.swaps else {
            return false;
        };
        if !self.control.seekable
            || swaps.slots() == 0
            || source.channels() != self.control.channels
            || source.sample_rate() != self.control.sample_rate
        {
            return false;
        }
        let (mut job, ring) = DecodeJob::new(source);
        let ended = job.fill(&self.frames) == Fill::Ended;
        let job = (!ended).then(|| ActiveJob::Float64(Box::new(job)));
        let Some(generation) = self.control.request_swap() else {
            return false;
        };
        self.control.set_tempo(effective_tempo);
        self.control
            .frame_position
            .store(start_frame, Ordering::Relaxed);
        self.control.feeder_eof.store(ended, Ordering::Release);
        if let Err(PushError::Full(_)) = swaps.push(RingSwap {
            generation,
            ring,
            start_frame,
            gain,
        }) {
            // Unreachable: the slot was checked and the engine is the only producer.
            self.control.end();
            return false;
        }
        self.send(FeedMsg::Replace {
            job,
            generation: player_generation,
        });
        true
    }

    pub(in crate::player) fn swap_in_raw(
        &mut self,
        source: Box<dyn RawBlockSource>,
        start_frame: u64,
        player_generation: u64,
    ) -> bool {
        let SwapProducer::Raw(swaps) = &mut self.swaps else {
            return false;
        };
        if !self.control.seekable
            || swaps.slots() == 0
            || source.channels() != self.control.channels
            || source.sample_rate() != self.control.sample_rate
        {
            return false;
        }
        let (mut job, ring) = RawDecodeJob::new(source);
        let ended = job.fill(&self.frames) == Fill::Ended;
        let job = (!ended).then(|| ActiveJob::Raw(Box::new(job)));
        let Some(generation) = self.control.request_swap() else {
            return false;
        };
        self.control.set_tempo(1.0);
        self.control
            .frame_position
            .store(start_frame, Ordering::Relaxed);
        self.control.feeder_eof.store(ended, Ordering::Release);
        if let Err(PushError::Full(_)) = swaps.push(RawRingSwap {
            generation,
            ring,
            start_frame,
        }) {
            self.control.end();
            return false;
        }
        self.send(FeedMsg::Replace {
            job,
            generation: player_generation,
        });
        true
    }
}

impl Drop for VoiceFeeder {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        // Disconnecting the channel ends the feeder's loop.
        self.tx = None;
        match &mut self.driver {
            FeedDriver::Thread(join) => {
                if let Some(join) = join.take() {
                    let _ = join.join();
                }
            }
            #[cfg(test)]
            FeedDriver::Inline { feeds, state } => feeds.unregister(state),
        }
    }
}
