//! Windows WASAPI Exclusive mode hardware driver using 100% safe `wasapi 0.28` APIs on a
//! dedicated MTA worker thread.

use std::num::{NonZeroU16, NonZeroU32};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rv_core::{
    ActiveTransportKind, AudioOutputDeviceInfo, HardwareBufferDuration, MaxHardwareBitDepth,
    WasapiExclusiveTransport,
};
use wasapi::{
    AudioClient, AudioRenderClient, Device, DeviceEnumerator, Direction, Handle, SampleType,
    StreamMode, WasapiError, WaveFormat, calculate_period_100ns, initialize_mta,
};

use super::cpal_shared;
use super::{
    DesiredHardwareTransport, DeviceOpenError, DriverOpenRequest, DriverStreamControl,
    DriverStreamTarget,
};
use crate::player::Cmd;
use crate::player::output::{OpenedOutputMeta, OutputPort};
use crate::player::render::{RawSilenceProtocol, RawWireEncoding, RtOutput, rt_output};
use crate::player::telemetry::GLOBAL_HARDWARE_OVERRUNS;

const HR_AUDCLNT_E_DEVICE_INVALIDATED: i32 = 0x8889_0004_u32 as i32;
const HR_AUDCLNT_E_UNSUPPORTED_FORMAT: i32 = 0x8889_0008_u32 as i32;
const HR_AUDCLNT_E_DEVICE_IN_USE: i32 = 0x8889_000A_u32 as i32;
const HR_AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED: i32 = 0x8889_000E_u32 as i32;
const HR_AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED: i32 = 0x8889_0019_u32 as i32;

struct SharedRunState {
    stop: AtomicBool,
    lock: Mutex<RunCommand>,
    cvar: Condvar,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunCommand {
    Paused,
    Playing,
    Stop,
}

struct WasapiExclusiveStream {
    state: Arc<SharedRunState>,
    join: Option<JoinHandle<()>>,
}

impl DriverStreamControl for WasapiExclusiveStream {
    fn play(&mut self) -> Result<(), String> {
        let mut guard = self
            .state
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *guard = RunCommand::Playing;
        self.state.cvar.notify_all();
        Ok(())
    }

    fn pause(&mut self) -> Result<(), String> {
        let mut guard = self
            .state
            .lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if *guard != RunCommand::Stop {
            *guard = RunCommand::Paused;
            self.state.cvar.notify_all();
        }
        Ok(())
    }
}

impl Drop for WasapiExclusiveStream {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        {
            let mut guard = self
                .state
                .lock
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            *guard = RunCommand::Stop;
            self.state.cvar.notify_all();
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

fn find_wasapi_device(
    enumerator: &DeviceEnumerator,
    selected_device_id: Option<&str>,
) -> Result<Device, String> {
    let Some(target_id) = selected_device_id else {
        return enumerator
            .get_default_device(Direction::Render)
            .map_err(|err| err.to_string());
    };
    if let Ok(dev) = enumerator.get_device(target_id) {
        return Ok(dev);
    }
    let resolved_name = cpal_shared::resolve_device_name(target_id);
    if let Ok(col) = enumerator.get_device_collection(Direction::Render) {
        for dev in (&col).into_iter().flatten() {
            if dev.get_id().ok().as_deref() == Some(target_id) {
                return Ok(dev);
            }
            let friendly = dev.get_friendlyname().ok();
            if friendly.as_deref() == Some(target_id)
                || (resolved_name.is_some() && friendly.as_deref() == resolved_name.as_deref())
            {
                return Ok(dev);
            }
        }
    }
    Err(format!(
        "WASAPI output device \"{target_id}\" was not found"
    ))
}

pub(super) fn populate_device_capabilities(dev: &mut AudioOutputDeviceInfo) {
    let _ = initialize_mta();
    let Ok(enumerator) = DeviceEnumerator::new() else {
        return;
    };
    let Ok(device) = find_wasapi_device(&enumerator, Some(&dev.id))
        .or_else(|_| find_wasapi_device(&enumerator, Some(&dev.name)))
    else {
        return;
    };
    let Ok(client) = device.get_iaudioclient() else {
        return;
    };
    let standard = [
        44_100_u32, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000,
    ];
    let mut rates = Vec::new();
    let mut saw_busy = false;
    let mut saw_disallowed = false;
    for rate in standard {
        let rate_usize = rate as usize;
        for fmt in [
            WaveFormat::new(32, 24, SampleType::Int, rate_usize, 2, None),
            WaveFormat::new(16, 16, SampleType::Int, rate_usize, 2, None),
            WaveFormat::new(32, 32, SampleType::Float, rate_usize, 2, None),
        ] {
            match client.is_supported_exclusive_with_quirks(&fmt) {
                Ok(_) => {
                    rates.push(rate);
                    break;
                }
                Err(WasapiError::Windows(ref werr)) => match werr.code().0 {
                    HR_AUDCLNT_E_DEVICE_IN_USE => saw_busy = true,
                    HR_AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => saw_disallowed = true,
                    _ => {}
                },
                Err(_) => {}
            }
        }
    }
    dev.busy_by_sound_server = saw_busy;
    dev.supports_exclusive = !saw_disallowed && (!rates.is_empty() || saw_busy);
    dev.supported_exclusive_rates = rates;
    dev.supports_native_dsd = false;
    dev.supports_hardware_volume = false;

    let probe_sr = dev
        .supported_exclusive_rates
        .first()
        .copied()
        .or(dev.default_sample_rate)
        .unwrap_or(48_000) as usize;
    let mut depths = dev.supported_bit_depths.clone();
    for (store_bits, valid_bits, report) in [
        (16, 16, 16_u8),
        (32, 24, 24_u8),
        (24, 24, 24_u8),
        (32, 32, 32_u8),
    ] {
        let fmt = WaveFormat::new(store_bits, valid_bits, SampleType::Int, probe_sr, 2, None);
        if client.is_supported_exclusive_with_quirks(&fmt).is_ok() && !depths.contains(&report) {
            depths.push(report);
        }
    }
    depths.sort_unstable();
    dev.supported_bit_depths = depths;
    if dev.max_channels.is_none() {
        dev.max_channels = dev.default_channels.or(Some(2));
    }

    let dop_32_24 = WaveFormat::new(32, 24, SampleType::Int, 176_400, 2, None);
    let dop_24_24 = WaveFormat::new(24, 24, SampleType::Int, 176_400, 2, None);
    dev.supports_dop = dev.supports_exclusive
        && (client
            .is_supported_exclusive_with_quirks(&dop_32_24)
            .is_ok()
            || client
                .is_supported_exclusive_with_quirks(&dop_24_24)
                .is_ok());
}

pub(super) fn supported_sample_rates(selected_device_id: Option<&str>) -> Vec<u32> {
    let _ = initialize_mta();
    let Ok(enumerator) = DeviceEnumerator::new() else {
        return Vec::new();
    };
    let Ok(device) = find_wasapi_device(&enumerator, selected_device_id) else {
        return Vec::new();
    };
    let Ok(client) = device.get_iaudioclient() else {
        return Vec::new();
    };
    let standard = [
        44_100_u32, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000,
    ];
    let mut out = Vec::new();
    for rate in standard {
        let rate_usize = rate as usize;
        let fmt32 = WaveFormat::new(32, 24, SampleType::Int, rate_usize, 2, None);
        let fmt16 = WaveFormat::new(16, 16, SampleType::Int, rate_usize, 2, None);
        let fmt_f32 = WaveFormat::new(32, 32, SampleType::Float, rate_usize, 2, None);
        if client.is_supported_exclusive_with_quirks(&fmt32).is_ok()
            || client.is_supported_exclusive_with_quirks(&fmt16).is_ok()
            || client.is_supported_exclusive_with_quirks(&fmt_f32).is_ok()
        {
            out.push(rate);
        }
    }
    out
}

#[derive(Clone, Copy)]
enum NegotiatedSampleFormat {
    Raw(RawWireEncoding, u8, bool),
    Float32,
}

fn candidate_formats(req: &DriverOpenRequest) -> Vec<WaveFormat> {
    let sr = req.sample_rate.get() as usize;
    let ch = usize::from(req.channels.get());
    let max_bits = match req.max_bit_depth {
        MaxHardwareBitDepth::Bit16 => 16_u8,
        MaxHardwareBitDepth::Bit24 => 24_u8,
        _ => 32_u8,
    };
    let mut candidates = Vec::new();
    match req.transport {
        DesiredHardwareTransport::Dop => {
            candidates.push(WaveFormat::new(32, 24, SampleType::Int, sr, ch, None));
            candidates.push(WaveFormat::new(24, 24, SampleType::Int, sr, ch, None));
            candidates.push(WaveFormat::new(32, 32, SampleType::Int, sr, ch, None));
        }
        DesiredHardwareTransport::IntegerPcm { bit_depth } => {
            let eff_bits = bit_depth.min(max_bits);
            if eff_bits <= 16 {
                candidates.push(WaveFormat::new(16, 16, SampleType::Int, sr, ch, None));
                if max_bits >= 24 {
                    candidates.push(WaveFormat::new(32, 24, SampleType::Int, sr, ch, None));
                    candidates.push(WaveFormat::new(24, 24, SampleType::Int, sr, ch, None));
                }
                if max_bits >= 32 {
                    candidates.push(WaveFormat::new(32, 32, SampleType::Int, sr, ch, None));
                }
            } else if eff_bits <= 24 {
                candidates.push(WaveFormat::new(32, 24, SampleType::Int, sr, ch, None));
                candidates.push(WaveFormat::new(24, 24, SampleType::Int, sr, ch, None));
                if max_bits >= 32 {
                    candidates.push(WaveFormat::new(32, 32, SampleType::Int, sr, ch, None));
                }
                candidates.push(WaveFormat::new(16, 16, SampleType::Int, sr, ch, None));
            } else {
                candidates.push(WaveFormat::new(32, 32, SampleType::Int, sr, ch, None));
                candidates.push(WaveFormat::new(32, 24, SampleType::Int, sr, ch, None));
                candidates.push(WaveFormat::new(24, 24, SampleType::Int, sr, ch, None));
            }
        }
        DesiredHardwareTransport::FloatPcm => {
            if max_bits >= 32 {
                candidates.push(WaveFormat::new(32, 32, SampleType::Float, sr, ch, None));
            }
            if max_bits >= 24 {
                candidates.push(WaveFormat::new(32, 24, SampleType::Int, sr, ch, None));
            }
            if max_bits >= 32 {
                candidates.push(WaveFormat::new(32, 32, SampleType::Int, sr, ch, None));
            }
            candidates.push(WaveFormat::new(16, 16, SampleType::Int, sr, ch, None));
        }
        DesiredHardwareTransport::NativeDsd => {}
    }
    candidates
}

fn negotiate_wave_format(
    client: &AudioClient,
    req: &DriverOpenRequest,
) -> Result<(WaveFormat, NegotiatedSampleFormat), DeviceOpenError> {
    let candidates = candidate_formats(req);
    let mut last_err = String::from("No supported WASAPI exclusive format");
    for cand in candidates {
        match client.is_supported_exclusive_with_quirks(&cand) {
            Ok(accepted) => {
                let bits = accepted.get_bitspersample();
                let valid = accepted.get_validbitspersample();
                let sample_type = accepted.get_subformat().unwrap_or(SampleType::Int);
                let decoded = match (sample_type, bits) {
                    (SampleType::Float, 32) => NegotiatedSampleFormat::Float32,
                    (SampleType::Int, 32) => NegotiatedSampleFormat::Raw(
                        RawWireEncoding::Le32,
                        valid.min(32) as u8,
                        true,
                    ),
                    (SampleType::Int, 24) => {
                        NegotiatedSampleFormat::Raw(RawWireEncoding::Packed24Msb, 24, true)
                    }
                    (SampleType::Int, 16) => {
                        NegotiatedSampleFormat::Raw(RawWireEncoding::Int16Top, 16, true)
                    }
                    _ => continue,
                };
                return Ok((accepted, decoded));
            }
            Err(err) => {
                if let Some(mapped) = classify_wasapi_error(&err)
                    && matches!(
                        mapped,
                        DeviceOpenError::DeviceBusy(_)
                            | DeviceOpenError::SelectedDeviceOffline { .. }
                    )
                {
                    return Err(mapped);
                }
                last_err = err.to_string();
            }
        }
    }
    Err(DeviceOpenError::UnsupportedFormat(last_err))
}

fn classify_wasapi_error(err: &WasapiError) -> Option<DeviceOpenError> {
    let WasapiError::Windows(werr) = err else {
        return None;
    };
    let code = werr.code().0;
    match code {
        HR_AUDCLNT_E_DEVICE_IN_USE => Some(DeviceOpenError::DeviceBusy(
            "WASAPI audio endpoint is in exclusive use by another application".to_owned(),
        )),
        HR_AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => Some(DeviceOpenError::DeviceBusy(
            "WASAPI exclusive mode is disabled for this audio endpoint".to_owned(),
        )),
        HR_AUDCLNT_E_UNSUPPORTED_FORMAT => {
            Some(DeviceOpenError::UnsupportedFormat(err.to_string()))
        }
        HR_AUDCLNT_E_DEVICE_INVALIDATED => Some(DeviceOpenError::SelectedDeviceOffline {
            message: err.to_string(),
        }),
        _ => None,
    }
}

fn init_exclusive_client(
    device: &Device,
    wave_fmt: &WaveFormat,
    transport_pref: WasapiExclusiveTransport,
    buffer_duration: HardwareBufferDuration,
) -> Result<(AudioClient, Option<Handle>, bool, i64), DeviceOpenError> {
    let mut client = device
        .get_iaudioclient()
        .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
    let (def_period, min_period) = client
        .get_device_period()
        .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
    let desired_hns = buffer_duration
        .duration_ms()
        .map(|ms| i64::from(ms).saturating_mul(10_000).max(min_period))
        .unwrap_or_else(|| min_period.max(def_period / 2));
    let mut period_hns = client
        .calculate_aligned_period_near(desired_hns, Some(128), wave_fmt)
        .unwrap_or(desired_hns.max(min_period));

    // Attempt 1: EventsExclusive (unless user explicitly requested PushPolling).
    if transport_pref != WasapiExclusiveTransport::PushPolling {
        let event_mode = StreamMode::EventsExclusive { period_hns };
        match client.initialize_client(wave_fmt, Direction::Render, event_mode, None) {
            Ok(()) => {
                let handle = client
                    .set_get_eventhandle()
                    .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
                return Ok((client, Some(handle), true, period_hns));
            }
            Err(WasapiError::Windows(ref werr))
                if werr.code().0 == HR_AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED =>
            {
                if let Ok(frames) = client.get_buffer_size() {
                    period_hns = calculate_period_100ns(
                        i64::from(frames),
                        i64::from(wave_fmt.get_samplespersec()),
                    );
                    let mut retry_client = device
                        .get_iaudioclient()
                        .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
                    if retry_client
                        .initialize_client(
                            wave_fmt,
                            Direction::Render,
                            StreamMode::EventsExclusive { period_hns },
                            None,
                        )
                        .is_ok()
                    {
                        let handle = retry_client
                            .set_get_eventhandle()
                            .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
                        return Ok((retry_client, Some(handle), true, period_hns));
                    }
                }
            }
            Err(ref err) => {
                if transport_pref == WasapiExclusiveTransport::EventDriven {
                    return Err(classify_wasapi_error(err)
                        .unwrap_or_else(|| DeviceOpenError::Unavailable(err.to_string())));
                }
                if let Some(mapped) = classify_wasapi_error(err)
                    && matches!(
                        mapped,
                        DeviceOpenError::DeviceBusy(_)
                            | DeviceOpenError::UnsupportedFormat(_)
                            | DeviceOpenError::SelectedDeviceOffline { .. }
                    )
                {
                    return Err(mapped);
                }
            }
        }
        if transport_pref == WasapiExclusiveTransport::EventDriven {
            return Err(DeviceOpenError::Unavailable(
                "WASAPI Event-Driven exclusive initialization failed".to_owned(),
            ));
        }
    }

    // Attempt 2: PollingExclusive (requested explicitly or fallback in Auto mode).
    let mut poll_client = device
        .get_iaudioclient()
        .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
    let poll_target = buffer_duration
        .duration_ms()
        .map(|ms| (i64::from(ms).saturating_mul(10_000) / 4).max(min_period))
        .unwrap_or(def_period);
    let aligned_poll_period = poll_client
        .calculate_aligned_period_near(poll_target, Some(128), wave_fmt)
        .unwrap_or(poll_target.max(100_000));
    let total_buf_hns = buffer_duration
        .duration_ms()
        .map(|ms| {
            i64::from(ms)
                .saturating_mul(10_000)
                .max(aligned_poll_period.saturating_mul(2))
        })
        .unwrap_or_else(|| aligned_poll_period.saturating_mul(8));
    let poll_mode = StreamMode::PollingExclusive {
        buffer_duration_hns: total_buf_hns,
        period_hns: aligned_poll_period,
    };
    match poll_client.initialize_client(wave_fmt, Direction::Render, poll_mode, None) {
        Ok(()) => Ok((poll_client, None, false, aligned_poll_period)),
        Err(WasapiError::Windows(ref werr))
            if werr.code().0 == HR_AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED =>
        {
            let frames = poll_client
                .get_buffer_size()
                .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
            let aligned =
                calculate_period_100ns(i64::from(frames), i64::from(wave_fmt.get_samplespersec()));
            let mut retry_poll = device
                .get_iaudioclient()
                .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;
            retry_poll
                .initialize_client(
                    wave_fmt,
                    Direction::Render,
                    StreamMode::PollingExclusive {
                        buffer_duration_hns: aligned.saturating_mul(8),
                        period_hns: aligned,
                    },
                    None,
                )
                .map_err(|err| {
                    classify_wasapi_error(&err)
                        .unwrap_or_else(|| DeviceOpenError::Unavailable(err.to_string()))
                })?;
            Ok((retry_poll, None, false, aligned))
        }
        Err(err) => Err(classify_wasapi_error(&err)
            .unwrap_or_else(|| DeviceOpenError::Unavailable(err.to_string()))),
    }
}

pub(super) fn open_wasapi_exclusive(
    req: &DriverOpenRequest,
    target: DriverStreamTarget<'_>,
) -> Result<(OutputPort, OpenedOutputMeta, Box<dyn DriverStreamControl>), DeviceOpenError> {
    if matches!(req.transport, DesiredHardwareTransport::NativeDsd) {
        return Err(DeviceOpenError::UnsupportedFormat(
            "WASAPI does not expose native 1-bit DSD; use DoP or DSD-to-PCM".to_owned(),
        ));
    }

    let req_clone = req.clone();
    let callbacks = Arc::clone(target.callbacks);
    let hardware_overruns = Arc::clone(target.hardware_overruns);
    let dither_mode = Arc::clone(target.dither_mode);
    let cmd_tx = target.cmd_tx.clone();
    let tap_hub = target.tap_hub.cloned();
    let shared_state = Arc::new(SharedRunState {
        stop: AtomicBool::new(false),
        lock: Mutex::new(RunCommand::Paused),
        cvar: Condvar::new(),
    });
    let worker_state = Arc::clone(&shared_state);

    let (init_tx, init_rx) =
        mpsc::sync_channel::<Result<(OutputPort, OpenedOutputMeta), DeviceOpenError>>(1);

    let join = thread::Builder::new()
        .name("rv-wasapi-excl".to_owned())
        .spawn(move || {
            let hr = initialize_mta();
            if hr.is_err() {
                let _ = init_tx.send(Err(DeviceOpenError::Unavailable(format!(
                    "WASAPI CoInitializeEx(MTA) failed: {hr:?}"
                ))));
                return;
            }

            let enumerator = match DeviceEnumerator::new() {
                Ok(e) => e,
                Err(err) => {
                    let _ = init_tx.send(Err(DeviceOpenError::Unavailable(err.to_string())));
                    return;
                }
            };
            let device =
                match find_wasapi_device(&enumerator, req_clone.selected_device_id.as_deref()) {
                    Ok(dev) => dev,
                    Err(msg) => {
                        let err = if req_clone.pause_on_disconnect
                            && req_clone.selected_device_id.is_some()
                        {
                            DeviceOpenError::SelectedDeviceOffline { message: msg }
                        } else {
                            DeviceOpenError::Unavailable(msg)
                        };
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

            let prob_client = match device.get_iaudioclient() {
                Ok(c) => c,
                Err(err) => {
                    let _ = init_tx.send(Err(classify_wasapi_error(&err)
                        .unwrap_or_else(|| DeviceOpenError::Unavailable(err.to_string()))));
                    return;
                }
            };

            let (wave_fmt, negotiated) = match negotiate_wave_format(&prob_client, &req_clone) {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                    return;
                }
            };
            drop(prob_client);

            let (audio_client, event_handle, _is_events, period_hns) = match init_exclusive_client(
                &device,
                &wave_fmt,
                req_clone.wasapi_transport,
                req_clone.buffer_duration,
            ) {
                Ok(res) => res,
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                    return;
                }
            };

            let render_client = match audio_client.get_audiorenderclient() {
                Ok(rc) => rc,
                Err(err) => {
                    let _ = init_tx.send(Err(DeviceOpenError::Unavailable(err.to_string())));
                    return;
                }
            };
            let buffer_frames = match audio_client.get_buffer_size() {
                Ok(b) => b as usize,
                Err(err) => {
                    let _ = init_tx.send(Err(DeviceOpenError::Unavailable(err.to_string())));
                    return;
                }
            };

            let ch = NonZeroU16::new(wave_fmt.get_nchannels().max(1)).unwrap_or(req_clone.channels);
            let sr = NonZeroU32::new(wave_fmt.get_samplespersec().max(1))
                .unwrap_or(req_clone.sample_rate);
            let blockalign = wave_fmt.get_blockalign() as usize;

            let (rings, mut rt) = rt_output(
                tap_hub.as_ref(),
                dither_mode,
                usize::from(ch.get()),
                sr.get(),
            );

            let active_transport = match (req_clone.transport, negotiated) {
                (DesiredHardwareTransport::Dop, NegotiatedSampleFormat::Raw(..)) => {
                    ActiveTransportKind::Dop
                }
                _ => ActiveTransportKind::Pcm,
            };
            if matches!(active_transport, ActiveTransportKind::Dop) {
                rt.set_idle_raw_protocol(
                    RawSilenceProtocol::DopAlternating0x05Fa0x69 {
                        msb_aligned_in_32: true,
                    },
                    usize::from(ch.get()),
                );
            } else if let NegotiatedSampleFormat::Raw(_, _, _) = negotiated {
                rt.set_idle_raw_protocol(RawSilenceProtocol::PcmZero, usize::from(ch.get()));
            }

            let (output_bits, output_is_integer, format_label) = match negotiated {
                NegotiatedSampleFormat::Raw(_, valid_bits, is_int) => {
                    let label = if matches!(active_transport, ActiveTransportKind::Dop) {
                        format!("DoP {valid_bits}-in-{}", wave_fmt.get_bitspersample())
                    } else {
                        format!("{valid_bits}-bit Int")
                    };
                    (valid_bits, is_int, label)
                }
                NegotiatedSampleFormat::Float32 => (32, false, "32-bit Float".to_owned()),
            };

            let dev_id = device
                .get_id()
                .ok()
                .or_else(|| req_clone.selected_device_id.clone());
            let dev_name = device
                .get_friendlyname()
                .ok()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "WASAPI Device".to_owned());

            let meta = OpenedOutputMeta {
                channels: ch,
                sample_rate: sr,
                output_bits,
                output_is_integer,
                is_exclusive: true,
                active_transport,
                format_label,
                device_id: dev_id,
                device_name: dev_name,
                driver_name: "WASAPI".to_owned(),
                supports_hardware_volume: false,
            };

            if init_tx.send(Ok((OutputPort::new(rings), meta))).is_err() {
                return;
            }

            wasapi_render_loop(
                audio_client,
                render_client,
                event_handle,
                buffer_frames,
                blockalign,
                usize::from(ch.get()),
                period_hns,
                negotiated,
                rt,
                worker_state,
                callbacks,
                hardware_overruns,
                cmd_tx,
            );
        })
        .map_err(|err| DeviceOpenError::Unavailable(err.to_string()))?;

    match init_rx.recv() {
        Ok(Ok((port, meta))) => Ok((
            port,
            meta,
            Box::new(WasapiExclusiveStream {
                state: shared_state,
                join: Some(join),
            }),
        )),
        Ok(Err(err)) => {
            let _ = join.join();
            Err(err)
        }
        Err(_) => {
            let _ = join.join();
            Err(DeviceOpenError::Unavailable(
                "WASAPI exclusive worker exited during initialization".to_owned(),
            ))
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "WASAPI render thread owns all pre-allocated buffers and device handles without heap allocs"
)]
fn wasapi_render_loop(
    audio_client: AudioClient,
    render_client: AudioRenderClient,
    event_handle: Option<Handle>,
    buffer_frames: usize,
    blockalign: usize,
    channels: usize,
    period_hns: i64,
    negotiated: NegotiatedSampleFormat,
    mut rt: RtOutput,
    state: Arc<SharedRunState>,
    callbacks: Arc<AtomicU64>,
    hardware_overruns: Arc<AtomicU64>,
    cmd_tx: mpsc::Sender<Cmd>,
) {
    let mut byte_buf = vec![0_u8; buffer_frames.saturating_mul(blockalign)];
    let mut f32_buf = vec![0.0_f32; buffer_frames.saturating_mul(channels)];
    let poll_sleep = Duration::from_micros(((period_hns / 10).max(500) / 2) as u64);

    loop {
        {
            let guard = state
                .lock
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let guard = state
                .cvar
                .wait_while(guard, |cmd| {
                    *cmd == RunCommand::Paused && !state.stop.load(Ordering::Acquire)
                })
                .unwrap_or_else(|poison| poison.into_inner());
            if *guard == RunCommand::Stop || state.stop.load(Ordering::Acquire) {
                break;
            }
        }

        // Prefill the hardware ring before starting the WASAPI stream.
        if let Ok(avail) = audio_client.get_available_space_in_frames() {
            let frames = (avail as usize).min(buffer_frames);
            if frames > 0 {
                let _ = write_wasapi_frames(
                    &render_client,
                    frames,
                    blockalign,
                    channels,
                    negotiated,
                    &mut rt,
                    &mut byte_buf,
                    &mut f32_buf,
                );
            }
        }
        if audio_client.start_stream().is_err() {
            let _ = cmd_tx.send(Cmd::DeviceDisconnected);
            break;
        }

        while !state.stop.load(Ordering::Acquire) {
            {
                let guard = state
                    .lock
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if *guard != RunCommand::Playing {
                    break;
                }
            }

            if let Some(ref handle) = event_handle {
                if handle.wait_for_event(1000).is_err() {
                    hardware_overruns.fetch_add(1, Ordering::Relaxed);
                    GLOBAL_HARDWARE_OVERRUNS.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
            } else {
                thread::sleep(poll_sleep);
            }

            let avail = match audio_client.get_available_space_in_frames() {
                Ok(n) => (n as usize).min(buffer_frames),
                Err(err) => {
                    if matches!(
                        err,
                        WasapiError::Windows(ref w) if w.code().0 == HR_AUDCLNT_E_DEVICE_INVALIDATED
                    ) {
                        let _ = cmd_tx.send(Cmd::DeviceDisconnected);
                    }
                    break;
                }
            };
            if avail == 0 {
                continue;
            }

            callbacks.fetch_add(1, Ordering::Relaxed);
            if let Err(err) = write_wasapi_frames(
                &render_client,
                avail,
                blockalign,
                channels,
                negotiated,
                &mut rt,
                &mut byte_buf,
                &mut f32_buf,
            ) {
                if matches!(
                    err,
                    WasapiError::Windows(ref w) if w.code().0 == HR_AUDCLNT_E_DEVICE_INVALIDATED
                ) {
                    let _ = cmd_tx.send(Cmd::DeviceDisconnected);
                }
                break;
            }
        }

        let _ = audio_client.stop_stream();
        let _ = audio_client.reset_stream();
    }
}

fn write_wasapi_frames(
    render_client: &AudioRenderClient,
    frames: usize,
    blockalign: usize,
    channels: usize,
    negotiated: NegotiatedSampleFormat,
    rt: &mut RtOutput,
    byte_buf: &mut [u8],
    f32_buf: &mut [f32],
) -> Result<(), WasapiError> {
    let byte_len = frames.saturating_mul(blockalign);
    let dst_bytes = &mut byte_buf[..byte_len];
    match negotiated {
        NegotiatedSampleFormat::Raw(encoding, _, _) => {
            rt.render_raw_bytes_with_delay(dst_bytes, encoding, Duration::ZERO);
        }
        NegotiatedSampleFormat::Float32 => {
            let sample_len = frames.saturating_mul(channels);
            let dst_f32 = &mut f32_buf[..sample_len];
            rt.render_with_delay(dst_f32, Duration::ZERO);
            for (sample, slot) in dst_f32
                .iter()
                .zip(dst_bytes.as_chunks_mut::<4>().0.iter_mut())
            {
                slot.copy_from_slice(&sample.to_le_bytes());
            }
        }
    }
    render_client.write_to_device(dst_bytes, None)
}
