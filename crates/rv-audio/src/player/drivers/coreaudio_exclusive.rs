//! macOS CoreAudio exclusive ("hog mode") hardware driver using 100% safe `coreaudio-rs` APIs.

use std::num::{NonZeroU16, NonZeroU32};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use coreaudio::audio_unit::audio_format::LinearPcmFlags;
use coreaudio::audio_unit::macos_helpers::{
    audio_unit_from_device_id_uninitialized, find_matching_physical_format,
    get_audio_device_ids_for_scope, get_available_sample_rates, get_default_device_id,
    get_device_id_from_name, get_device_name, get_hogging_pid,
    get_supported_physical_stream_formats, set_device_physical_stream_format,
    set_device_sample_rate, toggle_hog_mode,
};
use coreaudio::audio_unit::render_callback::{Args, data};
use coreaudio::audio_unit::{AudioUnit, Element, SampleFormat, Scope, StreamFormat};
use rv_core::{ActiveTransportKind, AudioOutputDeviceInfo, MaxHardwareBitDepth};

use super::cpal_shared;
use super::{
    DesiredHardwareTransport, DeviceOpenError, DriverOpenRequest, DriverStreamControl,
    DriverStreamTarget,
};
use crate::player::output::{OpenedOutputMeta, OutputPort};
use crate::player::render::{RawSilenceProtocol, rt_output};

pub(super) trait HogOps {
    fn get_hogging_pid(&self, device_id: u32) -> Result<i32, String>;
    fn toggle_hog_mode(&self, device_id: u32) -> Result<i32, String>;
    fn get_sample_rate(&self, device_id: u32) -> Result<f64, String>;
    fn set_sample_rate(&self, device_id: u32, hz: f64) -> Result<(), String>;
}

struct CoreAudioHogOps;

impl HogOps for CoreAudioHogOps {
    fn get_hogging_pid(&self, device_id: u32) -> Result<i32, String> {
        get_hogging_pid(device_id).map_err(|err| err.to_string())
    }

    fn toggle_hog_mode(&self, device_id: u32) -> Result<i32, String> {
        toggle_hog_mode(device_id).map_err(|err| err.to_string())
    }

    fn get_sample_rate(&self, device_id: u32) -> Result<f64, String> {
        let au = audio_unit_from_device_id_uninitialized(device_id, false)
            .map_err(|err| err.to_string())?;
        if let Ok(fmt) = au.stream_format(Scope::Output, Element::Output)
            && fmt.sample_rate > 0.0
        {
            return Ok(fmt.sample_rate);
        }
        au.sample_rate().map_err(|err| err.to_string())
    }

    fn set_sample_rate(&self, device_id: u32, hz: f64) -> Result<(), String> {
        set_device_sample_rate(device_id, hz).map_err(|err| err.to_string())
    }
}

/// RAII CoreAudio hog-mode + nominal sample rate lease.
///
/// Captures the endpoint's pre-hog sample rate BEFORE mutating `NominalSampleRate`, verifies no
/// other PID holds hog mode, acquires hog mode, and idempotently restores the original sample rate
/// and releases hog mode in [`Drop`].
struct HogLease<O: HogOps> {
    device_id: u32,
    our_pid: i32,
    pre_hog_rate: f64,
    released: bool,
    ops: O,
}

impl<O: HogOps> HogLease<O> {
    fn acquire(device_id: u32, our_pid: i32, ops: O) -> Result<Self, DeviceOpenError> {
        let hogger = ops
            .get_hogging_pid(device_id)
            .map_err(DeviceOpenError::Unavailable)?;
        if hogger != -1 && hogger != our_pid {
            return Err(DeviceOpenError::DeviceBusy(format!(
                "CoreAudio output device {device_id} is held in hog mode by PID {hogger}"
            )));
        }
        let pre_hog_rate = ops
            .get_sample_rate(device_id)
            .map_err(DeviceOpenError::Unavailable)?;
        if hogger == -1 {
            let new_hogger = ops
                .toggle_hog_mode(device_id)
                .map_err(DeviceOpenError::Unavailable)?;
            if new_hogger != our_pid {
                if new_hogger != -1 {
                    return Err(DeviceOpenError::DeviceBusy(format!(
                        "CoreAudio output device {device_id} was claimed in hog mode by PID {new_hogger}"
                    )));
                }
                return Err(DeviceOpenError::Unavailable(format!(
                    "CoreAudio device {device_id} refused hog mode lock"
                )));
            }
        }
        Ok(Self {
            device_id,
            our_pid,
            pre_hog_rate,
            released: false,
            ops,
        })
    }

    fn release_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if self.pre_hog_rate.is_finite()
            && self.pre_hog_rate > 0.0
            && let Ok(current) = self.ops.get_sample_rate(self.device_id)
            && (current - self.pre_hog_rate).abs() > 0.5
        {
            let _ = self.ops.set_sample_rate(self.device_id, self.pre_hog_rate);
        }
        if let Ok(hogger) = self.ops.get_hogging_pid(self.device_id)
            && hogger == self.our_pid
        {
            let _ = self.ops.toggle_hog_mode(self.device_id);
        }
    }
}

impl<O: HogOps> Drop for HogLease<O> {
    fn drop(&mut self) {
        self.release_inner();
    }
}

struct CoreAudioExclusiveStream {
    audio_unit: AudioUnit,
    running: bool,
    // Declared AFTER `audio_unit` so Rust drops `audio_unit` first before restoring sample rate
    // and releasing hog mode.
    _hog_lease: HogLease<CoreAudioHogOps>,
}

/// `kAudioDevicePropertyBufferFrameSize` (`'fsiz'`) property ID on `AUHAL` output units.
const AUDIO_DEVICE_PROP_BUFFER_FRAME_SIZE: u32 = 0x6673_697a;

impl DriverStreamControl for CoreAudioExclusiveStream {
    fn play(&mut self) -> Result<(), String> {
        if self.running {
            return Ok(());
        }
        self.audio_unit.start().map_err(|err| err.to_string())?;
        self.running = true;
        Ok(())
    }

    fn pause(&mut self) -> Result<(), String> {
        if !self.running {
            return Ok(());
        }
        self.audio_unit.stop().map_err(|err| err.to_string())?;
        self.running = false;
        Ok(())
    }

    fn set_hardware_volume(&mut self, _linear_gain: f32) -> Result<(), String> {
        Err(
            "CoreAudio AUHAL hardware volume control is unavailable in safe exclusive mode"
                .to_owned(),
        )
    }
}

impl Drop for CoreAudioExclusiveStream {
    fn drop(&mut self) {
        if self.running {
            let _ = self.audio_unit.stop();
            self.running = false;
        }
        let _ = self.audio_unit.uninitialize();
    }
}

fn resolve_coreaudio_device_id(selected_device_id: Option<&str>) -> Result<u32, String> {
    let output_ids = get_audio_device_ids_for_scope(Scope::Output).unwrap_or_default();
    let Some(target_id) = selected_device_id else {
        return get_default_device_id(false)
            .or_else(|| output_ids.first().copied())
            .ok_or_else(|| "No CoreAudio output device available".to_owned());
    };

    let trimmed = target_id.strip_prefix("coreaudio:").unwrap_or(target_id);
    if let Ok(parsed) = trimmed.parse::<u32>()
        && output_ids.contains(&parsed)
    {
        return Ok(parsed);
    }

    if let Some(cpal_name) = cpal_shared::resolve_device_name(target_id) {
        if let Some(id) = get_device_id_from_name(&cpal_name, false) {
            return Ok(id);
        }
        for &id in &output_ids {
            if get_device_name(id).ok().as_deref() == Some(cpal_name.as_str()) {
                return Ok(id);
            }
        }
    }

    if let Some(id) = get_device_id_from_name(target_id, false) {
        return Ok(id);
    }
    for &id in &output_ids {
        if get_device_name(id).ok().as_deref() == Some(target_id) {
            return Ok(id);
        }
    }
    Err(format!(
        "CoreAudio output device \"{target_id}\" was not found"
    ))
}

pub(super) fn populate_device_capabilities(dev: &mut AudioOutputDeviceInfo) {
    let Ok(device_id) = resolve_coreaudio_device_id(Some(&dev.id)) else {
        return;
    };
    let hog_query = get_hogging_pid(device_id);
    let rates = supported_sample_rates(Some(&dev.id));
    let our_pid = std::process::id() as i32;
    dev.supports_exclusive = hog_query.is_ok() && !rates.is_empty();
    dev.busy_by_sound_server = matches!(hog_query, Ok(pid) if pid != -1 && pid != our_pid);
    dev.supported_exclusive_rates = rates;
    dev.supports_native_dsd = false;
    dev.supports_hardware_volume = false;

    let mut depths = dev.supported_bit_depths.clone();
    let mut max_ch = dev.max_channels.or(dev.default_channels);
    let mut supports_176k_int = false;
    if let Ok(formats) = get_supported_physical_stream_formats(device_id) {
        for fmt in &formats {
            let max_rate = fmt.mSampleRateRange.mMaximum.max(fmt.mFormat.mSampleRate);
            let bits = fmt.mFormat.mBitsPerChannel;
            if max_rate >= 176_399.0 && bits >= 24 {
                supports_176k_int = true;
            }
            let norm_bits = if bits <= 16 {
                Some(16_u8)
            } else if bits <= 24 {
                Some(24_u8)
            } else if bits <= 32 {
                Some(32_u8)
            } else {
                None
            };
            if let Some(b) = norm_bits
                && !depths.contains(&b)
            {
                depths.push(b);
            }
            if fmt.mFormat.mChannelsPerFrame > 0 {
                let ch = fmt.mFormat.mChannelsPerFrame.min(u32::from(u16::MAX)) as u16;
                max_ch = Some(max_ch.map_or(ch, |cur| cur.max(ch)));
            }
        }
    }
    if !supports_176k_int {
        supports_176k_int = dev.supported_exclusive_rates.contains(&176_400);
    }
    depths.sort_unstable();
    dev.supported_bit_depths = depths;
    dev.max_channels = max_ch;
    dev.supports_dop = dev.supports_exclusive && supports_176k_int;
}

pub(super) fn supported_sample_rates(selected_device_id: Option<&str>) -> Vec<u32> {
    let Ok(device_id) = resolve_coreaudio_device_id(selected_device_id) else {
        return Vec::new();
    };
    let Ok(ranges) = get_available_sample_rates(device_id) else {
        return Vec::new();
    };
    let standard = [
        44_100_u32, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000,
    ];
    let mut out = Vec::new();
    for rate in standard {
        let rf = f64::from(rate);
        if ranges
            .iter()
            .any(|r| rf >= r.mMinimum - 0.5 && rf <= r.mMaximum + 0.5)
        {
            out.push(rate);
        }
    }
    out
}

pub(super) fn open_coreaudio_exclusive(
    req: &DriverOpenRequest,
    target: DriverStreamTarget<'_>,
) -> Result<(OutputPort, OpenedOutputMeta, Box<dyn DriverStreamControl>), DeviceOpenError> {
    if matches!(req.transport, DesiredHardwareTransport::NativeDsd) {
        return Err(DeviceOpenError::UnsupportedFormat(
            "CoreAudio does not expose native 1-bit DSD; use DoP or DSD-to-PCM".to_owned(),
        ));
    }

    let device_id = match resolve_coreaudio_device_id(req.selected_device_id.as_deref()) {
        Ok(id) => id,
        Err(msg) => {
            return if req.pause_on_disconnect && req.selected_device_id.is_some() {
                Err(DeviceOpenError::SelectedDeviceOffline { message: msg })
            } else {
                Err(DeviceOpenError::Unavailable(msg))
            };
        }
    };

    let req_rate_f64 = f64::from(req.sample_rate.get());
    let rate_supported = get_available_sample_rates(device_id)
        .map(|ranges| {
            ranges
                .iter()
                .any(|r| req_rate_f64 >= r.mMinimum - 0.5 && req_rate_f64 <= r.mMaximum + 0.5)
        })
        .unwrap_or(false);
    if !rate_supported {
        return Err(DeviceOpenError::UnsupportedFormat(format!(
            "CoreAudio device {device_id} does not advertise {} Hz",
            req.sample_rate.get()
        )));
    }

    let our_pid = std::process::id() as i32;
    let hog_lease = HogLease::acquire(device_id, our_pid, CoreAudioHogOps)?;

    if (hog_lease.pre_hog_rate - req_rate_f64).abs() > 0.5 {
        set_device_sample_rate(device_id, req_rate_f64)
            .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
    }

    let use_float = matches!(req.transport, DesiredHardwareTransport::FloatPcm);
    if !use_float {
        // Prefer matching 16/24/32-bit signed-integer physical stream format honoring
        // `max_bit_depth` so DoP and integer bit-perfect PCM bypass CoreAudio float conversion.
        let ch_u32 = u32::from(req.channels.get());
        let candidate_16 = StreamFormat {
            sample_rate: req_rate_f64,
            sample_format: SampleFormat::I16,
            flags: LinearPcmFlags::IS_SIGNED_INTEGER | LinearPcmFlags::IS_PACKED,
            channels: ch_u32,
        };
        let candidate_24 = StreamFormat {
            sample_rate: req_rate_f64,
            sample_format: SampleFormat::I24,
            flags: LinearPcmFlags::IS_SIGNED_INTEGER | LinearPcmFlags::IS_PACKED,
            channels: ch_u32,
        };
        let candidate_32 = StreamFormat {
            sample_rate: req_rate_f64,
            sample_format: SampleFormat::I32,
            flags: LinearPcmFlags::IS_SIGNED_INTEGER | LinearPcmFlags::IS_PACKED,
            channels: ch_u32,
        };
        let physical_match = if matches!(req.transport, DesiredHardwareTransport::Dop) {
            find_matching_physical_format(device_id, candidate_24)
                .or_else(|| find_matching_physical_format(device_id, candidate_32))
        } else {
            match req.max_bit_depth {
                MaxHardwareBitDepth::Bit16 => {
                    find_matching_physical_format(device_id, candidate_16)
                }
                MaxHardwareBitDepth::Bit24 => {
                    find_matching_physical_format(device_id, candidate_24)
                        .or_else(|| find_matching_physical_format(device_id, candidate_16))
                }
                _ => find_matching_physical_format(device_id, candidate_24)
                    .or_else(|| find_matching_physical_format(device_id, candidate_32))
                    .or_else(|| find_matching_physical_format(device_id, candidate_16)),
            }
        };
        if let Some(physical_fmt) = physical_match {
            let _ = set_device_physical_stream_format(device_id, physical_fmt);
        }
    }

    let mut audio_unit = audio_unit_from_device_id_uninitialized(device_id, false)
        .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
    if let Some(target_ms) = req.buffer_duration.duration_ms() {
        let frames = ((u64::from(req.sample_rate.get()) * u64::from(target_ms)) / 1000)
            .clamp(64, 16_384) as u32;
        let _ = audio_unit.set_property(
            AUDIO_DEVICE_PROP_BUFFER_FRAME_SIZE,
            Scope::Global,
            Element::Output,
            Some(&frames),
        );
    }
    let supports_hardware_volume = false;

    let client_fmt = if use_float {
        StreamFormat {
            sample_rate: req_rate_f64,
            sample_format: SampleFormat::F32,
            flags: LinearPcmFlags::IS_FLOAT | LinearPcmFlags::IS_PACKED,
            channels: u32::from(req.channels.get()),
        }
    } else {
        StreamFormat {
            sample_rate: req_rate_f64,
            sample_format: SampleFormat::I32,
            flags: LinearPcmFlags::IS_SIGNED_INTEGER | LinearPcmFlags::IS_PACKED,
            channels: u32::from(req.channels.get()),
        }
    };
    audio_unit
        .set_stream_format(client_fmt, Scope::Input, Element::Output)
        .map_err(|err| DeviceOpenError::UnsupportedFormat(err.to_string()))?;

    let actual_fmt = audio_unit
        .stream_format(Scope::Input, Element::Output)
        .unwrap_or(client_fmt);
    let actual_ch = NonZeroU16::new(actual_fmt.channels.clamp(1, u32::from(u16::MAX)) as u16)
        .unwrap_or(req.channels);
    let actual_sr =
        NonZeroU32::new(actual_fmt.sample_rate.round().max(1.0) as u32).unwrap_or(req.sample_rate);

    let active_transport = match req.transport {
        DesiredHardwareTransport::Dop => ActiveTransportKind::Dop,
        DesiredHardwareTransport::IntegerPcm { .. } | DesiredHardwareTransport::FloatPcm => {
            ActiveTransportKind::Pcm
        }
        DesiredHardwareTransport::NativeDsd => ActiveTransportKind::NativeDsd,
    };

    let (rings, mut rt) = rt_output(
        target.tap_hub,
        Arc::clone(target.dither_mode),
        usize::from(actual_ch.get()),
        actual_sr.get(),
    );
    if matches!(req.transport, DesiredHardwareTransport::Dop) {
        rt.set_idle_raw_protocol(
            RawSilenceProtocol::DopAlternating0x05Fa0x69 {
                msb_aligned_in_32: true,
            },
            usize::from(actual_ch.get()),
        );
    } else if matches!(req.transport, DesiredHardwareTransport::IntegerPcm { .. }) {
        rt.set_idle_raw_protocol(RawSilenceProtocol::PcmZero, usize::from(actual_ch.get()));
    }

    let cb = Arc::clone(target.callbacks);
    if use_float {
        audio_unit
            .set_render_callback::<_, data::Interleaved<f32>>(
                move |args: Args<data::Interleaved<f32>>| {
                    cb.fetch_add(1, Ordering::Relaxed);
                    rt.render_with_delay(args.data.buffer, Duration::ZERO);
                    Ok(())
                },
            )
            .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
    } else {
        audio_unit
            .set_render_callback::<_, data::Interleaved<i32>>(
                move |args: Args<data::Interleaved<i32>>| {
                    cb.fetch_add(1, Ordering::Relaxed);
                    rt.render_i32_with_delay(args.data.buffer, Duration::ZERO);
                    Ok(())
                },
            )
            .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
    }

    if let Err(first_err) = audio_unit.initialize() {
        // Give external USB DACs a brief clock-lock settle window if sample rate just changed.
        let deadline = Instant::now() + Duration::from_millis(80);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        audio_unit
            .initialize()
            .map_err(|_| DeviceOpenError::Unavailable(first_err.to_string()))?;
    }

    let device_name = get_device_name(device_id)
        .ok()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("CoreAudio Device {device_id}"));
    let (output_bits, output_is_integer, format_label) = match req.transport {
        DesiredHardwareTransport::Dop => (24, true, "DoP 24-in-32".to_owned()),
        DesiredHardwareTransport::IntegerPcm { bit_depth } => (
            bit_depth.clamp(16, 32),
            true,
            format!("{}-bit Int", bit_depth.clamp(16, 32)),
        ),
        DesiredHardwareTransport::FloatPcm => (32, false, "32-bit Float".to_owned()),
        DesiredHardwareTransport::NativeDsd => (1, true, "Native DSD".to_owned()),
    };

    let meta = OpenedOutputMeta {
        channels: actual_ch,
        sample_rate: actual_sr,
        output_bits,
        output_is_integer,
        is_exclusive: true,
        active_transport,
        format_label,
        device_id: req
            .selected_device_id
            .clone()
            .or_else(|| Some(format!("coreaudio:{device_id}"))),
        device_name,
        driver_name: "CoreAudio".to_owned(),
        supports_hardware_volume,
    };

    let control = CoreAudioExclusiveStream {
        audio_unit,
        running: false,
        _hog_lease: hog_lease,
    };
    Ok((OutputPort::new(rings), meta, Box::new(control)))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[derive(Default)]
    struct MockHogState {
        hogging_pid: i32,
        sample_rate: f64,
        actions: Vec<String>,
    }

    #[derive(Clone)]
    struct MockHogOps(Rc<RefCell<MockHogState>>);

    impl HogOps for MockHogOps {
        fn get_hogging_pid(&self, _device_id: u32) -> Result<i32, String> {
            Ok(self.0.borrow().hogging_pid)
        }

        fn toggle_hog_mode(&self, _device_id: u32) -> Result<i32, String> {
            let mut st = self.0.borrow_mut();
            if st.hogging_pid == -1 {
                st.hogging_pid = 4242;
                st.actions.push("hog_acquire".to_owned());
            } else {
                st.hogging_pid = -1;
                st.actions.push("hog_release".to_owned());
            }
            Ok(st.hogging_pid)
        }

        fn get_sample_rate(&self, _device_id: u32) -> Result<f64, String> {
            Ok(self.0.borrow().sample_rate)
        }

        fn set_sample_rate(&self, _device_id: u32, hz: f64) -> Result<(), String> {
            let mut st = self.0.borrow_mut();
            st.sample_rate = hz;
            st.actions.push(format!("set_rate_{hz:.0}"));
            Ok(())
        }
    }

    #[test]
    fn hog_lease_returns_device_busy_when_another_pid_owns_device() {
        let state = Rc::new(RefCell::new(MockHogState {
            hogging_pid: 9999,
            sample_rate: 48_000.0,
            actions: Vec::new(),
        }));
        let res = HogLease::acquire(10, 4242, MockHogOps(Rc::clone(&state)));
        assert!(matches!(res, Err(DeviceOpenError::DeviceBusy(_))));
        assert!(state.borrow().actions.is_empty());
    }

    #[test]
    fn hog_lease_restores_pre_hog_sample_rate_and_releases_hog_idempotently_on_drop() {
        let state = Rc::new(RefCell::new(MockHogState {
            hogging_pid: -1,
            sample_rate: 44_100.0,
            actions: Vec::new(),
        }));
        {
            let mut lease = HogLease::acquire(10, 4242, MockHogOps(Rc::clone(&state))).unwrap();
            assert_eq!(state.borrow().hogging_pid, 4242);
            lease.ops.set_sample_rate(10, 176_400.0).unwrap();
            lease.release_inner();
            // Second release must be a complete no-op.
            lease.release_inner();
        }
        let st = state.borrow();
        assert_eq!(st.hogging_pid, -1);
        assert!((st.sample_rate - 44_100.0).abs() < 0.1);
        assert_eq!(
            st.actions,
            vec![
                "hog_acquire",
                "set_rate_176400",
                "set_rate_44100",
                "hog_release"
            ]
        );
    }
}
