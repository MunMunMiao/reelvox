//! Feeding voices: the per-voice `rv-audio-feed` thread that decodes into the voice's ring.
//!
//! The output thread builds a voice's pipeline (decoder, then conversion to the output format),
//! prefills its ring, and hands the pipeline and the ring's producer to a [`VoiceFeeder`]. The
//! feeder's thread keeps the ring full, compiles EQ coefficients when the bands change, and frees
//! rings that seeks left behind. In-place seeks prepare a whole new ring on the output thread and
//! pass it to the callback through a [`RingSwap`], tagged with the generation that
//! [`PlaybackControl::request_swap`] reserved, so stale samples are never played.
//!
//! Tests run the same [`FeedState`] synchronously through [`InlineFeeds`] instead of a thread.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, PushError, RingBuffer};

use super::lock_mutex;
use super::render::{PlaybackControl, RingReader, RingSwap, SwapGain, VoiceRings};
use super::sources::BlockSource;
use super::telemetry::GLOBAL_NATIVE_FRAMES_PROCESSED;
use crate::decoder::DecodeCancelToken;
use crate::dsp::{EqBand, EqPlan};

/// Audio each voice buffers ahead of the callback. Covers disk wakeups, FFmpeg pipe hiccups,
/// and OS scheduling jitter without adding pause/seek/track-switch latency (those gate or swap
/// rings immediately without draining).
pub(super) const RING_SECONDS: f64 = 0.50;

/// The feeder tops the ring up this often while it plays (an eighth of the ring).
const FEED_PERIOD: Duration = Duration::from_millis(31);

/// Samples decoded per pipeline read.
const FEED_BLOCK_SAMPLES: usize = 4096;

/// Ring capacity in samples for `RING_SECONDS` of audio in this format.
pub(super) fn ring_capacity(channels: usize, sample_rate: u32) -> usize {
    let channels = channels.max(1);
    let frames = (f64::from(sample_rate) * RING_SECONDS).ceil() as usize;
    frames.max(FEED_BLOCK_SAMPLES / channels) * channels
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

/// A pipeline and the producer of the ring it fills.
pub(super) struct DecodeJob {
    source: Box<dyn BlockSource>,
    ring: Producer<f32>,
    scratch: Vec<f32>,
    channels: usize,
}

impl DecodeJob {
    /// A new ring for `source`, sized for its format.
    pub(super) fn new(source: Box<dyn BlockSource>) -> (Self, RingReader) {
        let channels = usize::from(source.channels().get()).max(1);
        let capacity = ring_capacity(channels, source.sample_rate().get());
        let (ring, reader) = RingBuffer::new(capacity);
        let scratch_len = ((FEED_BLOCK_SAMPLES / channels).max(1)) * channels;
        (
            Self {
                source,
                ring,
                scratch: vec![0.0; scratch_len],
                channels,
            },
            RingReader::new(reader),
        )
    }

    /// Decodes into the ring until it is full or the pipeline ends.
    pub(super) fn fill(&mut self, frames: &FrameCounter) -> Fill {
        let channels = self.channels;
        loop {
            let free = (self.ring.slots() / channels) * channels;
            let wanted = free.min(self.scratch.len());
            if wanted == 0 {
                return Fill::Full;
            }
            let read = self.source.read_block(&mut self.scratch[..wanted]);
            let read = (read / channels) * channels;
            if read == 0 {
                return Fill::Ended;
            }
            let (pushed, _) = self.ring.push_partial_slice(&self.scratch[..read]);
            frames.add((pushed.len() / channels) as u64);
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

enum FeedMsg {
    /// A seek replaced the ring: decode into the new one (`None` when it already ended).
    Replace(Option<Box<DecodeJob>>),
    /// Something the feeder reacts to changed (resume, EQ bands): run a pass now.
    Wake,
}

/// Everything a voice's feeder owns. One [`Self::step`] is one pass; the thread repeats it.
pub(super) struct FeedState {
    control: Arc<PlaybackControl>,
    job: Option<Box<DecodeJob>>,
    rx: Receiver<FeedMsg>,
    eq: EqFeed,
    retired_rings: Consumer<RingReader>,
    frames: FrameCounter,
}

impl FeedState {
    fn apply(&mut self, msg: FeedMsg) {
        match msg {
            FeedMsg::Replace(job) => self.job = job,
            FeedMsg::Wake => {}
        }
    }

    /// One pass: apply queued messages, free rings the callback handed back, publish EQ
    /// coefficients if the bands changed, and top the ring up. `false` once the engine dropped
    /// the [`VoiceFeeder`].
    pub(super) fn step(&mut self) -> bool {
        loop {
            match self.rx.try_recv() {
                Ok(msg) => self.apply(msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
        while let Ok(ring) = self.retired_rings.pop() {
            drop(ring);
        }
        self.eq.publish();
        if let Some(job) = &mut self.job
            && job.fill(&self.frames) == Fill::Ended
        {
            // Dropping the producer tells the callback the track ends after these samples.
            self.job = None;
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
    }
}

/// How feeders run: a thread each in production, synchronous passes in tests.
#[derive(Clone)]
pub(super) enum FeedMode {
    Threaded,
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

/// The output thread's handle on a voice's feeder. Dropping it stops the feeder.
pub(super) struct VoiceFeeder {
    control: Arc<PlaybackControl>,
    tx: Option<Sender<FeedMsg>>,
    swaps: Producer<RingSwap>,
    frames: FrameCounter,
    /// Cancelled before joining, so a feeder blocked on the FFmpeg stream returns.
    cancel: Option<DecodeCancelToken>,
    driver: FeedDriver,
}

/// What a new feeder starts with.
pub(super) struct FeedSetup {
    pub(super) control: Arc<PlaybackControl>,
    /// `None` when the pipeline already ended while prefilling.
    pub(super) job: Option<Box<DecodeJob>>,
    pub(super) rings: VoiceRings,
    pub(super) eq_state: Arc<SharedEqState>,
    pub(super) eq_version: u64,
    pub(super) frames: FrameCounter,
    pub(super) cancel: Option<DecodeCancelToken>,
}

impl VoiceFeeder {
    pub(super) fn start(setup: FeedSetup, mode: &FeedMode) -> Self {
        let (tx, rx) = mpsc::channel();
        let sample_rate = f64::from(setup.control.sample_rate.get());
        let state = FeedState {
            control: Arc::clone(&setup.control),
            job: setup.job,
            rx,
            eq: EqFeed {
                shared: setup.eq_state,
                seen: setup.eq_version,
                sample_rate,
                plans: setup.rings.eq_plans,
                pending: None,
            },
            retired_rings: setup.rings.retired_rings,
            frames: setup.frames.clone(),
        };
        let driver = match mode {
            FeedMode::Threaded => FeedDriver::Thread(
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
            swaps: setup.rings.swaps,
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

    /// Runs a feeding pass soon: after a resume, or when the EQ bands changed.
    pub(super) fn wake(&self) {
        self.send(FeedMsg::Wake);
    }

    /// Seeks in place: `source` must already be positioned at `start_frame`. Its ring is
    /// prefilled here, then handed to the callback and the feeder. Returns `false`, leaving the
    /// voice untouched, when the voice has ended, the formats differ, or seeks are piling up
    /// faster than the callback takes them; the caller then reopens the track.
    pub(super) fn swap_in(
        &mut self,
        source: Box<dyn BlockSource>,
        start_frame: u64,
        gain: SwapGain,
    ) -> bool {
        if !self.control.seekable
            || self.swaps.slots() == 0
            || source.channels() != self.control.channels
            || source.sample_rate() != self.control.sample_rate
        {
            return false;
        }
        let (mut job, ring) = DecodeJob::new(source);
        let job = (job.fill(&self.frames) == Fill::Full).then(|| Box::new(job));
        let Some(generation) = self.control.request_swap() else {
            return false;
        };
        self.control
            .frame_position
            .store(start_frame, Ordering::Relaxed);
        if let Err(PushError::Full(_)) = self.swaps.push(RingSwap {
            generation,
            ring,
            start_frame,
            gain,
        }) {
            // Unreachable: the slot was checked and the engine is the only producer.
            self.control.end();
            return false;
        }
        self.send(FeedMsg::Replace(job));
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
