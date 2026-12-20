//! Output devices: enumeration, driver selection, stream lifecycle, disconnect detection,
//! headless drain thread, and the engine's side of the voice rings.

use std::num::{NonZeroU16, NonZeroU32};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rtrb::PushError;
use rv_core::{ActiveTransportKind, OutputAccessMode};

use super::drivers::DriverStreamControl;
use super::feed::VoiceFeeder;
use super::render::{
    PlaybackControl, RtOutput, VoiceHandoff, VoiceRingEnds, VoiceSubmission, rt_output,
};
use super::{Shared, lock_mutex};
use crate::tap::AudioTapHub;

#[cfg(test)]
pub(super) static FORCE_DEVICE_FAILURE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PhysicalTransportSpec {
    pub(super) driver_mode: OutputAccessMode,
    pub(super) transport_kind: ActiveTransportKind,
    pub(super) is_raw_payload: bool,
    pub(super) is_integer_transport: bool,
    pub(super) sample_rate: u32,
    pub(super) channels: u16,
}

#[derive(Debug, Clone)]
pub(super) struct OpenedOutputMeta {
    pub(super) channels: NonZeroU16,
    pub(super) sample_rate: NonZeroU32,
    pub(super) output_bits: u8,
    pub(super) output_is_integer: bool,
    pub(super) is_exclusive: bool,
    pub(super) active_transport: ActiveTransportKind,
    pub(super) format_label: String,
    pub(super) device_id: Option<String>,
    pub(super) device_name: String,
    pub(super) driver_name: String,
    pub(super) supports_hardware_volume: bool,
}

impl OpenedOutputMeta {
    pub(super) fn output_bits(&self) -> u8 {
        self.output_bits
    }

    pub(super) fn output_is_integer(&self) -> bool {
        self.output_is_integer
    }

    pub(super) fn format_summary(&self) -> String {
        let hz = self.sample_rate.get();
        let hz_str = if hz.is_multiple_of(1000) {
            format!("{} kHz", hz / 1000)
        } else {
            format!("{:.1} kHz", f64::from(hz) / 1000.0)
        };
        let mode = if self.is_exclusive {
            "Exclusive"
        } else {
            "Shared"
        };
        format!(
            "{} {mode} · {} / {}",
            self.driver_name, self.format_label, hz_str
        )
    }
}

/// The engine's ends of the renderer's voice rings.
pub(super) struct OutputPort {
    rings: VoiceRingEnds,
    pending_immediate: Option<VoiceSubmission>,
    pending_gapless: Option<VoiceSubmission>,
}

impl OutputPort {
    pub(super) fn new(rings: VoiceRingEnds) -> Self {
        Self {
            rings,
            pending_immediate: None,
            pending_gapless: None,
        }
    }

    /// Hands `sub` to the renderer. An `Immediate` submission drops any un-pushed `GaplessAfterCurrent`
    /// and bumps `gapless_epoch` so any earlier `GaplessAfterCurrent` in `inbox` is discarded.
    pub(super) fn submit(&mut self, mut sub: VoiceSubmission) {
        self.collect();
        match sub.handoff {
            VoiceHandoff::Immediate => {
                self.pending_gapless = None;
                self.rings.gapless_epoch.fetch_add(1, Ordering::AcqRel);
                sub.gapless_epoch = self.rings.gapless_epoch.load(Ordering::Acquire);
                self.pending_immediate = Some(sub);
            }
            VoiceHandoff::GaplessAfterCurrent | VoiceHandoff::Crossfade { .. } => {
                sub.gapless_epoch = self.rings.gapless_epoch.load(Ordering::Acquire);
                self.pending_gapless = Some(sub);
            }
        }
        self.flush();
    }

    pub(super) fn clear_gapless(&mut self) {
        self.pending_gapless = None;
        self.rings.gapless_epoch.fetch_add(1, Ordering::AcqRel);
        self.rings.clear_gapless.store(true, Ordering::Release);
    }

    /// Retries handing over voices that did not fit while the renderer was not running.
    pub(super) fn flush(&mut self) {
        if let Some(sub) = self.pending_immediate.take()
            && let Err(PushError::Full(sub)) = self.rings.inbox.push(sub)
        {
            self.pending_immediate = Some(sub);
            return;
        }
        if let Some(sub) = self.pending_gapless.take()
            && let Err(PushError::Full(sub)) = self.rings.inbox.push(sub)
        {
            self.pending_gapless = Some(sub);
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
    Hardware(Box<dyn DriverStreamControl>),
    Headless {
        gate: Arc<HeadlessGate>,
        join: Option<JoinHandle<()>>,
    },
    #[cfg(test)]
    Null,
}

pub(super) struct Backend {
    pub(super) port: OutputPort,
    pub(super) gain_bits: Arc<AtomicU64>,
    pub(super) stream: StreamHandle,
    pub(super) stream_paused: bool,
    pub(super) device_format: Option<(NonZeroU16, NonZeroU32)>,
    pub(super) output_meta: Option<OpenedOutputMeta>,
    pub(super) physical_spec: Option<PhysicalTransportSpec>,
    pub(super) selected_device_offline: bool,
    pub(super) device_error: Option<String>,
    pub(super) source: Option<Arc<PlaybackControl>>,
    pub(super) feeder: Option<VoiceFeeder>,
    /// Outgoing voice feeder kept alive while `RtOutput` finishes a `Crossfade`/`Automix` tail.
    pub(super) retiring_source: Option<Arc<PlaybackControl>>,
    pub(super) retiring_feeder: Option<VoiceFeeder>,
}

impl Backend {
    /// A backend rendered by a drain thread on a real-time clock, with no hardware device.
    pub(super) fn headless(
        callbacks: Arc<AtomicU64>,
        device_error: Option<String>,
        selected_device_offline: bool,
        tap_hub: Option<&Arc<AudioTapHub>>,
        dither_mode: Arc<AtomicU8>,
    ) -> Self {
        let (rings, rt) = rt_output(tap_hub, dither_mode, 2, 48_000);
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
        let mut backend = Self::new(
            OutputPort::new(rings),
            StreamHandle::Headless {
                gate,
                join: Some(drain_join),
            },
            NonZeroU16::new(2).zip(NonZeroU32::new(48_000)),
            None,
            device_error,
        );
        backend.selected_device_offline = selected_device_offline;
        backend
    }

    pub(super) fn new(
        port: OutputPort,
        stream: StreamHandle,
        device_format: Option<(NonZeroU16, NonZeroU32)>,
        output_meta: Option<OpenedOutputMeta>,
        device_error: Option<String>,
    ) -> Self {
        Self {
            port,
            gain_bits: Arc::new(AtomicU64::new(1.0f64.to_bits())),
            stream,
            stream_paused: true,
            device_format,
            output_meta,
            physical_spec: None,
            selected_device_offline: false,
            device_error,
            source: None,
            feeder: None,
            retiring_source: None,
            retiring_feeder: None,
        }
    }

    pub(super) fn play_stream(&mut self, shared: &Shared) -> Result<(), String> {
        if !self.stream_paused {
            return Ok(());
        }
        match &mut self.stream {
            StreamHandle::Hardware(stream) => stream.play()?,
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
        match &mut self.stream {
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

    pub(super) fn set_hardware_volume(&mut self, linear_gain: f32) -> Result<(), String> {
        match &mut self.stream {
            StreamHandle::Hardware(stream) => stream.set_hardware_volume(linear_gain),
            StreamHandle::Headless { .. } => {
                Err("Headless output does not support hardware volume".to_owned())
            }
            #[cfg(test)]
            StreamHandle::Null => {
                if self
                    .output_meta
                    .as_ref()
                    .is_some_and(|m| m.supports_hardware_volume)
                {
                    Ok(())
                } else {
                    Err("Simulated device does not support hardware volume".to_owned())
                }
            }
        }
    }

    /// Ends the current voice and stops its feeder. The renderer plays silence until the next
    /// voice arrives.
    pub(super) fn retire_source(&mut self) {
        self.port.clear_gapless();
        if let Some(ret_src) = self.retiring_source.take() {
            ret_src.end();
        }
        self.retiring_feeder = None;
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
    let mut buffer = vec![0.0f64; DRAIN_BUFFER_SAMPLES];
    while gate.wait_open(&callbacks) {
        let started = Instant::now();
        rt.adopt();
        let len = drain_period_samples(rt.format(), buffer.len());
        rt.render_f64_with_delay(&mut buffer[..len], Duration::ZERO);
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
