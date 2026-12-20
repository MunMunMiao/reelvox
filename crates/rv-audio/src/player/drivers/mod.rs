//! OS-specific output audio drivers: `cpal` shared mixer and 3-OS exclusive/direct modes.

use std::num::{NonZeroU16, NonZeroU32};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64};
use std::sync::mpsc::Sender;

use rv_core::{
    AudioOutputDeviceInfo, HardwareBufferDuration, MaxHardwareBitDepth, WasapiExclusiveTransport,
};

use super::Cmd;
use super::output::{OpenedOutputMeta, OutputPort};
use crate::tap::AudioTapHub;

#[cfg(target_os = "linux")]
pub(super) mod alsa_direct;
#[cfg(target_os = "macos")]
pub(super) mod coreaudio_exclusive;
pub(super) mod cpal_shared;
#[cfg(target_os = "windows")]
pub(super) mod wasapi_exclusive;

/// Hardware transport mode requested by the playback engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::player) enum DesiredHardwareTransport {
    /// True 1-bit Native DSD (`ALSA` `DSD_U32_BE`/`LE` or `DSD_U16`).
    NativeDsd,
    /// DSD over PCM (DoP v1.1) inside a 24-in-32 integer container.
    Dop,
    /// Bit-perfect integer PCM (`16`, `24`, or `32` bits).
    IntegerPcm { bit_depth: u8 },
    /// Standard 32-bit float PCM.
    FloatPcm,
}

/// Parameters for opening either a shared or exclusive hardware output stream.
#[derive(Debug, Clone)]
pub(in crate::player) struct DriverOpenRequest {
    pub(in crate::player) selected_device_id: Option<String>,
    pub(in crate::player) pause_on_disconnect: bool,
    pub(in crate::player) prefer_stereo_on_multichannel: bool,
    pub(in crate::player) sample_rate: NonZeroU32,
    pub(in crate::player) channels: NonZeroU16,
    pub(in crate::player) transport: DesiredHardwareTransport,
    pub(in crate::player) pipewire_rate_hint: Option<u32>,
    pub(in crate::player) buffer_duration: HardwareBufferDuration,
    #[cfg_attr(
        not(target_os = "windows"),
        expect(dead_code, reason = "consumed by WASAPI exclusive driver on Windows")
    )]
    pub(in crate::player) wasapi_transport: WasapiExclusiveTransport,
    pub(in crate::player) max_bit_depth: MaxHardwareBitDepth,
}

/// Typed failure when opening a hardware audio endpoint.
#[derive(Debug, Clone)]
pub(in crate::player) enum DeviceOpenError {
    /// Exclusive lock / hog mode is held by another process or application.
    DeviceBusy(String),
    /// User-selected device ID is no longer present or refused connections.
    SelectedDeviceOffline { message: String },
    /// The endpoint cannot accept the requested `(transport, sample_rate, channels)` tuple.
    UnsupportedFormat(String),
    /// Generic backend initialization failure.
    Unavailable(String),
}

impl DeviceOpenError {
    pub(in crate::player) fn into_message(self) -> String {
        match self {
            Self::DeviceBusy(msg)
            | Self::SelectedDeviceOffline { message: msg }
            | Self::UnsupportedFormat(msg)
            | Self::Unavailable(msg) => msg,
        }
    }
}

/// Shared handles passed into every driver's audio render callback/thread.
#[derive(Clone)]
pub(in crate::player) struct DriverStreamTarget<'a> {
    pub(in crate::player) callbacks: &'a Arc<AtomicU64>,
    pub(in crate::player) hardware_overruns: &'a Arc<AtomicU64>,
    pub(in crate::player) tap_hub: Option<&'a Arc<AudioTapHub>>,
    pub(in crate::player) dither_mode: &'a Arc<AtomicU8>,
    pub(in crate::player) cmd_tx: &'a Sender<Cmd>,
}

/// Polymorphic hardware stream handle (`cpal::Stream`, CoreAudio `AudioUnit`, WASAPI MTA thread,
/// or ALSA direct thread).
pub(in crate::player) trait DriverStreamControl: Send {
    fn play(&mut self) -> Result<(), String>;
    fn pause(&mut self) -> Result<(), String>;
    fn set_hardware_volume(&mut self, _linear_gain: f32) -> Result<(), String> {
        Err("Hardware volume control unsupported on this stream".to_owned())
    }
}

/// Enumerates physical output devices with OS-accurate exclusive / DoP / Native DSD capability flags.
pub(in crate::player) fn list_output_devices() -> Vec<AudioOutputDeviceInfo> {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    let mut devices = cpal_shared::list_output_devices();
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let devices = cpal_shared::list_output_devices();

    #[cfg(target_os = "macos")]
    {
        for dev in &mut devices {
            coreaudio_exclusive::populate_device_capabilities(dev);
        }
    }

    #[cfg(target_os = "windows")]
    {
        for dev in &mut devices {
            wasapi_exclusive::populate_device_capabilities(dev);
        }
    }

    #[cfg(target_os = "linux")]
    {
        alsa_direct::merge_alsa_direct_devices(&mut devices);
    }

    devices
}

pub(in crate::player) fn current_default_device_id() -> Option<String> {
    cpal_shared::current_default_device_id()
}

/// Returns discrete sample rates advertised by the endpoint (best-effort), used to stay in
/// Exclusive mode and downsample cleanly when source rate exceeds DAC hardware max rate.
pub(in crate::player) fn supported_exclusive_sample_rates(
    selected_device_id: Option<&str>,
) -> Vec<u32> {
    #[cfg(target_os = "macos")]
    {
        coreaudio_exclusive::supported_sample_rates(selected_device_id)
    }
    #[cfg(target_os = "windows")]
    {
        wasapi_exclusive::supported_sample_rates(selected_device_id)
    }
    #[cfg(target_os = "linux")]
    {
        alsa_direct::supported_sample_rates(selected_device_id)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = selected_device_id;
        Vec::new()
    }
}

/// Opens the OS shared mixer stream via `cpal`.
pub(in crate::player) fn open_shared_driver(
    req: &DriverOpenRequest,
    target: DriverStreamTarget<'_>,
) -> Result<(OutputPort, OpenedOutputMeta, Box<dyn DriverStreamControl>), DeviceOpenError> {
    cpal_shared::open_cpal_stream(
        req.selected_device_id.as_deref(),
        req.pause_on_disconnect,
        req.prefer_stereo_on_multichannel,
        req.pipewire_rate_hint,
        req.buffer_duration,
        target,
    )
}

/// Opens a hardware-exclusive / direct-access stream on the current OS.
pub(in crate::player) fn open_exclusive_driver(
    req: &DriverOpenRequest,
    target: DriverStreamTarget<'_>,
) -> Result<(OutputPort, OpenedOutputMeta, Box<dyn DriverStreamControl>), DeviceOpenError> {
    #[cfg(target_os = "macos")]
    {
        coreaudio_exclusive::open_coreaudio_exclusive(req, target)
    }
    #[cfg(target_os = "windows")]
    {
        wasapi_exclusive::open_wasapi_exclusive(req, target)
    }
    #[cfg(target_os = "linux")]
    {
        alsa_direct::open_alsa_direct(req, target)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (req, target);
        Err(DeviceOpenError::Unavailable(
            "Exclusive hardware audio output is unsupported on this OS".to_owned(),
        ))
    }
}
