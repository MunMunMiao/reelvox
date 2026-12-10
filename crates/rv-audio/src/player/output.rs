//! Output devices: the cpal stream (or the headless drain thread) that runs [`RtOutput`], and the
//! engine's side of the rings that hand voices to it.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rtrb::PushError;

use super::feed::VoiceFeeder;
use super::render::{PlaybackControl, RtOutput, Voice, VoiceRingEnds, rt_output};
use super::telemetry::GLOBAL_HARDWARE_OVERRUNS;
use super::{Shared, lock_mutex};
use crate::tap::AudioTapHub;

/// Largest slice of a non-`f32` device buffer rendered at once.
const RENDER_SCRATCH_SAMPLES: usize = 8 * 1024;

#[cfg(test)]
pub(super) static FORCE_DEVICE_FAILURE: AtomicBool = AtomicBool::new(false);

/// The engine's ends of the renderer's voice rings.
pub(super) struct OutputPort {
    rings: VoiceRingEnds,
    /// The newest voice, while the renderer has not taken the ones before it.
    pending: Option<Box<Voice>>,
}

impl OutputPort {
    pub(super) fn new(rings: VoiceRingEnds) -> Self {
        Self {
            rings,
            pending: None,
        }
    }

    /// Hands `voice` to the renderer, which switches to it at its next period. A voice it has
    /// not taken yet is replaced and freed here.
    pub(super) fn submit(&mut self, voice: Box<Voice>) {
        self.collect();
        self.pending = Some(voice);
        self.flush();
    }

    /// Retries handing over a voice that did not fit while the renderer was not running.
    pub(super) fn flush(&mut self) {
        if let Some(voice) = self.pending.take()
            && let Err(PushError::Full(voice)) = self.rings.inbox.push(voice)
        {
            self.pending = Some(voice);
        }
    }

    /// Frees the voices the renderer handed back.
    pub(super) fn collect(&mut self) {
        while let Ok(voice) = self.rings.retired.pop() {
            drop(voice);
        }
    }
}

pub(super) struct HeadlessGate {
    stop: AtomicBool,
    paused: Mutex<bool>,
    cvar: Condvar,
    /// Set while the drain thread is blocked on `cvar` because the stream is suspended.
    #[cfg(test)]
    pub(super) parked: AtomicBool,
}

impl HeadlessGate {
    /// Blocks while the stream is suspended, then counts one drain callback. Returns `false`
    /// once the drain must exit.
    ///
    /// The callback is counted under the gate lock, so once `pause_stream` has closed the gate
    /// no further callback can be counted; a period already in flight was counted before.
    fn wait_open(&self, callbacks: &AtomicU64) -> bool {
        let guard = lock_mutex(&self.paused);
        let _guard = self
            .cvar
            .wait_while(guard, |paused| {
                let park = *paused && !self.stop.load(Ordering::Acquire);
                #[cfg(test)]
                self.parked.store(park, Ordering::SeqCst);
                park
            })
            .unwrap_or_else(|poison| poison.into_inner());
        if self.stop.load(Ordering::Acquire) {
            return false;
        }
        callbacks.fetch_add(1, Ordering::Relaxed);
        true
    }
}

pub(super) enum StreamHandle {
    Hardware(cpal::Stream),
    Headless {
        gate: Arc<HeadlessGate>,
        join: Option<JoinHandle<()>>,
    },
    #[cfg(test)]
    Null,
}

pub(super) struct Backend {
    pub(super) port: OutputPort,
    pub(super) gain_bits: Arc<AtomicU32>,
    pub(super) stream: StreamHandle,
    pub(super) stream_paused: bool,
    pub(super) device_format: Option<(rodio::ChannelCount, rodio::SampleRate)>,
    pub(super) device_error: Option<String>,
    pub(super) source: Option<Arc<PlaybackControl>>,
    pub(super) feeder: Option<VoiceFeeder>,
}

fn build_cpal_stream_for_config(
    device: &cpal::Device,
    channels: rodio::ChannelCount,
    sample_rate: rodio::SampleRate,
    buffer_size: cpal::BufferSize,
    sample_format: cpal::SampleFormat,
    callbacks: &Arc<AtomicU64>,
    hardware_overruns: &Arc<AtomicU64>,
    tap_hub: Option<&Arc<AudioTapHub>>,
) -> Result<(OutputPort, cpal::Stream), String> {
    let (rings, mut rt) = rt_output(tap_hub);
    let ch = usize::from(channels.get());
    let sr = u64::from(sample_rate.get()).max(1);
    let step = (RENDER_SCRATCH_SAMPLES / ch) * ch;
    let stream_config = cpal::StreamConfig {
        channels: channels.get(),
        sample_rate: sample_rate.get(),
        buffer_size,
    };
    let cb = Arc::clone(callbacks);
    let hw_overruns = Arc::clone(hardware_overruns);
    let err_cb = move |err: cpal::Error| {
        if err.kind() == cpal::ErrorKind::Xrun {
            hw_overruns.fetch_add(1, Ordering::Relaxed);
            GLOBAL_HARDWARE_OVERRUNS.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(error = %err, "audio hardware I/O overload (xrun)");
        } else {
            tracing::error!(error = %err, kind = ?err.kind(), "audio stream error");
        }
    };
    macro_rules! build_streams {
        ($($variant:ident, $ty:ty);+ $(;)?) => {
            match sample_format {
                cpal::SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
                    stream_config,
                    move |data, info| {
                        cb.fetch_add(1, Ordering::Relaxed);
                        let ts = info.timestamp();
                        let delay = ts.playback.saturating_duration_since(ts.callback);
                        rt.render_with_delay(data, delay);
                    },
                    err_cb,
                    None,
                ),
                $(
                    cpal::SampleFormat::$variant => {
                        // Rendered as f32 into a buffer allocated here, before the stream starts.
                        let mut scratch = vec![0.0f32; step];
                        device.build_output_stream::<$ty, _, _>(
                            stream_config,
                            move |data: &mut [$ty], info| {
                                cb.fetch_add(1, Ordering::Relaxed);
                                let ts = info.timestamp();
                                let base_delay = ts.playback.saturating_duration_since(ts.callback);
                                let mut rendered_frames = 0u64;
                                for chunk in data.chunks_mut(step) {
                                    let rendered = &mut scratch[..chunk.len()];
                                    let chunk_offset = Duration::from_nanos(
                                        rendered_frames.saturating_mul(1_000_000_000) / sr,
                                    );
                                    rt.render_with_delay(
                                        rendered,
                                        base_delay.saturating_add(chunk_offset),
                                    );
                                    for (dst, sample) in chunk.iter_mut().zip(rendered.iter()) {
                                        *dst = cpal::Sample::from_sample(*sample);
                                    }
                                    rendered_frames =
                                        rendered_frames.saturating_add((chunk.len() / ch) as u64);
                                }
                            },
                            err_cb,
                            None,
                        )
                    }
                )+
                other => return Err(format!("Unsupported audio sample format: {other}")),
            }
        };
    }
    let stream = build_streams!(
        F64, f64;
        I8, i8;
        I16, i16;
        I24, cpal::I24;
        I32, i32;
        I64, i64;
        U8, u8;
        U16, u16;
        U24, cpal::U24;
        U32, u32;
        U64, u64;
    )
    .map_err(|err| err.to_string())?;
    Ok((OutputPort::new(rings), stream))
}

fn try_open_device_cpal(
    device: &cpal::Device,
    callbacks: &Arc<AtomicU64>,
    hardware_overruns: &Arc<AtomicU64>,
    try_fallbacks: bool,
    tap_hub: Option<&Arc<AudioTapHub>>,
) -> Result<
    (
        OutputPort,
        (rodio::ChannelCount, rodio::SampleRate),
        cpal::Stream,
    ),
    String,
> {
    let default_cfg = device
        .default_output_config()
        .map_err(|err| err.to_string())?;
    let channels = rodio::ChannelCount::new(default_cfg.channels())
        .ok_or_else(|| "Device reported zero channels".to_owned())?;
    let sample_rate = rodio::SampleRate::new(default_cfg.sample_rate())
        .ok_or_else(|| "Device reported zero sample rate".to_owned())?;
    // Respect the OS/device native I/O buffer period instead of forcing a global device-wide
    // frame size (which hurts Bluetooth/A2DP and co-resident audio apps). Visual analyzers stay
    // locked to 60/120 Hz via `OutputCallbackInfo` playback timestamps in `AudioTap`.
    let initial = build_cpal_stream_for_config(
        device,
        channels,
        sample_rate,
        cpal::BufferSize::Default,
        default_cfg.sample_format(),
        callbacks,
        hardware_overruns,
        tap_hub,
    );
    match initial {
        Ok((port, stream)) => Ok((port, (channels, sample_rate), stream)),
        Err(first_err) => {
            if !try_fallbacks {
                return Err(first_err);
            }
            let Ok(ranges) = device.supported_output_configs() else {
                return Err(first_err);
            };
            let mut supported: Vec<_> = ranges.collect();
            supported.sort_by(|a, b| b.cmp_default_heuristics(a));
            for sf in supported {
                let min_rate = sf.min_sample_rate();
                let max_rate = sf.max_sample_rate();
                let mut candidates = Vec::with_capacity(3);
                candidates.push(sf.with_max_sample_rate());
                if 44_100 < max_rate && 44_100 > min_rate {
                    candidates.push(sf.with_sample_rate(44_100));
                }
                candidates.push(sf.with_sample_rate(min_rate));
                for cfg in candidates {
                    let Some(ch) = rodio::ChannelCount::new(cfg.channels()) else {
                        continue;
                    };
                    let Some(sr) = rodio::SampleRate::new(cfg.sample_rate()) else {
                        continue;
                    };
                    if let Ok((port, stream)) = build_cpal_stream_for_config(
                        device,
                        ch,
                        sr,
                        cpal::BufferSize::Default,
                        cfg.sample_format(),
                        callbacks,
                        hardware_overruns,
                        tap_hub,
                    ) {
                        return Ok((port, (ch, sr), stream));
                    }
                }
            }
            Err(first_err)
        }
    }
}

pub(super) fn open_default_cpal_stream(
    callbacks: &Arc<AtomicU64>,
    hardware_overruns: &Arc<AtomicU64>,
    tap_hub: Option<&Arc<AudioTapHub>>,
) -> Result<
    (
        OutputPort,
        (rodio::ChannelCount, rodio::SampleRate),
        cpal::Stream,
    ),
    String,
> {
    let host = cpal::default_host();
    let initial_err = match host.default_output_device() {
        Some(device) => {
            match try_open_device_cpal(&device, callbacks, hardware_overruns, false, tap_hub) {
                Ok(opened) => return Ok(opened),
                Err(err) => err,
            }
        }
        None => "No output audio device".to_owned(),
    };
    if let Ok(devices) = host.output_devices() {
        for device in devices {
            let non_null = device
                .description()
                .map(|desc| desc.driver().is_some_and(|driver| driver != "null"))
                .unwrap_or(false);
            if !non_null {
                continue;
            }
            if let Ok(opened) =
                try_open_device_cpal(&device, callbacks, hardware_overruns, true, tap_hub)
            {
                return Ok(opened);
            }
        }
    }
    Err(initial_err)
}

impl Backend {
    /// A backend rendered by a drain thread on a real-time clock, with no device.
    pub(super) fn headless(
        callbacks: Arc<AtomicU64>,
        device_error: Option<String>,
        tap_hub: Option<&Arc<AudioTapHub>>,
    ) -> Self {
        let (rings, rt) = rt_output(tap_hub);
        let gate = Arc::new(HeadlessGate {
            stop: AtomicBool::new(false),
            paused: Mutex::new(true),
            cvar: Condvar::new(),
            #[cfg(test)]
            parked: AtomicBool::new(false),
        });
        let drain_gate = Arc::clone(&gate);
        let drain_join = thread::Builder::new()
            .name("rv-audio-drain".to_owned())
            .spawn(move || drain_loop(rt, drain_gate, callbacks))
            .expect("spawn headless drain");
        Self::new(
            OutputPort::new(rings),
            StreamHandle::Headless {
                gate,
                join: Some(drain_join),
            },
            None,
            device_error,
        )
    }

    pub(super) fn new(
        port: OutputPort,
        stream: StreamHandle,
        device_format: Option<(rodio::ChannelCount, rodio::SampleRate)>,
        device_error: Option<String>,
    ) -> Self {
        Self {
            port,
            gain_bits: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            stream,
            stream_paused: true,
            device_format,
            device_error,
            source: None,
            feeder: None,
        }
    }

    pub(super) fn play_stream(&mut self, shared: &Shared) -> Result<(), String> {
        if !self.stream_paused {
            return Ok(());
        }
        match &self.stream {
            StreamHandle::Hardware(stream) => stream.play().map_err(|err| err.to_string())?,
            StreamHandle::Headless { gate, .. } => {
                *lock_mutex(&gate.paused) = false;
                gate.cvar.notify_all();
            }
            #[cfg(test)]
            StreamHandle::Null => {}
        }
        self.stream_paused = false;
        shared.stream_suspended.store(false, Ordering::Release);
        self.port.flush();
        Ok(())
    }

    pub(super) fn pause_stream(&mut self, shared: &Shared) {
        if self.stream_paused {
            return;
        }
        match &self.stream {
            StreamHandle::Hardware(stream) => {
                if let Err(err) = stream.pause() {
                    tracing::warn!(%err, "failed to pause audio hardware stream");
                }
            }
            StreamHandle::Headless { gate, .. } => {
                *lock_mutex(&gate.paused) = true;
            }
            #[cfg(test)]
            StreamHandle::Null => {}
        }
        self.stream_paused = true;
        shared.stream_suspended.store(true, Ordering::Release);
    }

    /// Ends the current voice and stops its feeder. The renderer plays silence until the next
    /// voice arrives.
    pub(super) fn retire_source(&mut self) {
        if let Some(source) = self.source.take() {
            source.end();
        }
        self.feeder = None;
    }

    fn stop_drain(&mut self) {
        if let StreamHandle::Headless { gate, join } = &mut self.stream
            && let Some(handle) = join.take()
        {
            gate.stop.store(true, Ordering::Release);
            {
                let _guard = lock_mutex(&gate.paused);
                gate.cvar.notify_all();
            }
            let _ = handle.join();
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.retire_source();
        self.stop_drain();
    }
}

/// Render period of the headless drain: the silent clock advances in steps of this length.
const DRAIN_PERIOD: Duration = Duration::from_millis(20);

/// One drain period of 8-channel 192 kHz audio.
const DRAIN_BUFFER_SAMPLES: usize = 32 * 1024;

fn drain_loop(mut rt: RtOutput, gate: Arc<HeadlessGate>, callbacks: Arc<AtomicU64>) {
    let mut buffer = vec![0.0f32; DRAIN_BUFFER_SAMPLES];
    while gate.wait_open(&callbacks) {
        let started = Instant::now();
        rt.adopt();
        let len = drain_period_samples(rt.format(), buffer.len());
        rt.render(&mut buffer[..len]);
        let elapsed = started.elapsed();
        if elapsed < DRAIN_PERIOD {
            thread::sleep(DRAIN_PERIOD - elapsed);
        }
    }
}

/// Samples in one [`DRAIN_PERIOD`] of the voice's format, so the headless clock runs at real time.
fn drain_period_samples(format: Option<(usize, u32)>, max: usize) -> usize {
    let Some((channels, sample_rate)) = format else {
        return 0;
    };
    let frames = (u64::from(sample_rate) * DRAIN_PERIOD.as_millis() as u64 / 1000) as usize;
    ((frames * channels).min(max) / channels) * channels
}

pub(super) fn device_open_forced_failure() -> bool {
    #[cfg(test)]
    {
        FORCE_DEVICE_FAILURE.load(Ordering::SeqCst)
    }
    #[cfg(not(test))]
    {
        false
    }
}
