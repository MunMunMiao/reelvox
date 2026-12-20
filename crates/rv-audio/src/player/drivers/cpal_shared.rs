//! Standard shared-mixer audio output driver via `cpal`.
//!
//! On Linux (PipeWire/ALSA), `pipewire_rate_hint` or a process `PIPEWIRE_RATE` setting requests a
//! matching stream sample rate from `cpal` when supported by the endpoint without unsafe `set_var`.

use std::num::{NonZeroU16, NonZeroU32};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rv_core::{ActiveTransportKind, AudioOutputDeviceInfo, HardwareBufferDuration};

use super::{DeviceOpenError, DriverStreamControl, DriverStreamTarget};
use crate::player::Cmd;
use crate::player::output::{OpenedOutputMeta, OutputPort};
use crate::player::render::rt_output;
use crate::player::telemetry::GLOBAL_HARDWARE_OVERRUNS;

pub(super) struct CpalStreamControl {
    stream: cpal::Stream,
}

impl DriverStreamControl for CpalStreamControl {
    fn play(&mut self) -> Result<(), String> {
        self.stream.play().map_err(|err| err.to_string())
    }

    fn pause(&mut self) -> Result<(), String> {
        self.stream.pause().map_err(|err| err.to_string())
    }
}

/// Enumerates physical output devices on the default audio host, skipping virtual `"null"` sinks.
pub(super) fn list_output_devices() -> Vec<AudioOutputDeviceInfo> {
    let host = cpal::default_host();
    let default_id = host
        .default_output_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string());
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for device in devices {
        let desc = device.description().ok();
        let is_null = desc
            .as_ref()
            .and_then(|d| d.driver())
            .is_some_and(|driver| driver == "null");
        if is_null {
            continue;
        }
        let Ok(dev_id) = device.id() else {
            continue;
        };
        let id_str = dev_id.to_string();
        let name = desc
            .as_ref()
            .map(|d| d.name().to_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| id_str.clone());
        let cfg = device.default_output_config().ok();
        let (max_channels, supported_bit_depths) = probe_cpal_device_limits(&device, cfg.as_ref());
        out.push(AudioOutputDeviceInfo {
            is_system_default: default_id.as_deref() == Some(id_str.as_str()),
            id: id_str,
            name,
            default_sample_rate: cfg.as_ref().map(|c| c.sample_rate()),
            default_channels: cfg.as_ref().map(|c| c.channels()),
            default_sample_format: cfg
                .as_ref()
                .map(|c| format_cpal_sample_format(c.sample_format()).to_owned()),
            supports_exclusive: false,
            supports_dop: false,
            supports_native_dsd: false,
            supports_hardware_volume: false,
            supported_exclusive_rates: Vec::new(),
            supported_bit_depths,
            max_channels,
            busy_by_sound_server: false,
        });
    }
    out
}

pub(in crate::player) fn resolve_device_name(target_id: &str) -> Option<String> {
    let host = cpal::default_host();
    let dev = find_cpal_device(&host, target_id)?;
    dev.description().ok().map(|d| d.name().to_owned())
}

pub(super) fn format_cpal_sample_format(fmt: cpal::SampleFormat) -> &'static str {
    match fmt {
        cpal::SampleFormat::I8 => "8-bit Int",
        cpal::SampleFormat::U8 => "8-bit UInt",
        cpal::SampleFormat::I16 => "16-bit Int",
        cpal::SampleFormat::U16 => "16-bit UInt",
        cpal::SampleFormat::I24 => "24-bit Int",
        cpal::SampleFormat::U24 => "24-bit UInt",
        cpal::SampleFormat::I32 => "32-bit Int",
        cpal::SampleFormat::U32 => "32-bit UInt",
        cpal::SampleFormat::I64 => "64-bit Int",
        cpal::SampleFormat::U64 => "64-bit UInt",
        cpal::SampleFormat::F32 => "32-bit Float",
        cpal::SampleFormat::F64 => "64-bit Float",
        _ => "PCM",
    }
}

fn cpal_bits_and_int_and_label(fmt: cpal::SampleFormat) -> (u8, bool, String) {
    let bits = match fmt {
        cpal::SampleFormat::I8 | cpal::SampleFormat::U8 => 8,
        cpal::SampleFormat::I16 | cpal::SampleFormat::U16 => 16,
        cpal::SampleFormat::I24 | cpal::SampleFormat::U24 => 24,
        cpal::SampleFormat::I32 | cpal::SampleFormat::U32 | cpal::SampleFormat::F32 => 32,
        cpal::SampleFormat::I64 | cpal::SampleFormat::U64 | cpal::SampleFormat::F64 => 64,
        _ => 32,
    };
    let is_int = matches!(
        fmt,
        cpal::SampleFormat::I16 | cpal::SampleFormat::I24 | cpal::SampleFormat::I32
    );
    (bits, is_int, format_cpal_sample_format(fmt).to_owned())
}

fn build_cpal_stream_for_config(
    device: &cpal::Device,
    channels: NonZeroU16,
    sample_rate: NonZeroU32,
    buffer_size: cpal::BufferSize,
    sample_format: cpal::SampleFormat,
    target: &DriverStreamTarget<'_>,
) -> Result<(OutputPort, cpal::Stream), String> {
    let (rings, mut rt) = rt_output(
        target.tap_hub,
        Arc::clone(target.dither_mode),
        usize::from(channels.get()),
        sample_rate.get(),
    );
    let stream_config = cpal::StreamConfig {
        channels: channels.get(),
        sample_rate: sample_rate.get(),
        buffer_size,
    };
    let cb = Arc::clone(target.callbacks);
    let hw_overruns = Arc::clone(target.hardware_overruns);
    let disconnect_tx = target.cmd_tx.clone();
    let err_cb = move |err: cpal::Error| match err.kind() {
        cpal::ErrorKind::Xrun => {
            hw_overruns.fetch_add(1, Ordering::Relaxed);
            GLOBAL_HARDWARE_OVERRUNS.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(error = %err, "audio hardware I/O overload (xrun)");
        }
        cpal::ErrorKind::DeviceNotAvailable
        | cpal::ErrorKind::StreamInvalidated
        | cpal::ErrorKind::HostUnavailable
        | cpal::ErrorKind::DeviceChanged => {
            tracing::warn!(error = %err, kind = ?err.kind(), "audio output device disconnected/changed");
            let _ = disconnect_tx.send(Cmd::DeviceDisconnected);
        }
        _ => {
            tracing::error!(error = %err, kind = ?err.kind(), "audio stream error");
        }
    };

    let stream = match sample_format {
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
        cpal::SampleFormat::F64 => device.build_output_stream::<f64, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_f64_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_output_stream::<i16, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_i16_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::U16 => device.build_output_stream::<u16, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_u16_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::I24 => device.build_output_stream::<cpal::I24, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_i24_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::I32 => device.build_output_stream::<i32, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_i32_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::I8 => device.build_output_stream::<i8, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_sample_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::U8 => device.build_output_stream::<u8, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_sample_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::U24 => device.build_output_stream::<cpal::U24, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_sample_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::U32 => device.build_output_stream::<u32, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_sample_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::I64 => device.build_output_stream::<i64, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_sample_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        cpal::SampleFormat::U64 => device.build_output_stream::<u64, _, _>(
            stream_config,
            move |data, info| {
                cb.fetch_add(1, Ordering::Relaxed);
                let ts = info.timestamp();
                let delay = ts.playback.saturating_duration_since(ts.callback);
                rt.render_sample_with_delay(data, delay);
            },
            err_cb,
            None,
        ),
        other => return Err(format!("Unsupported audio sample format: {other}")),
    }
    .map_err(|err| err.to_string())?;

    Ok((OutputPort::new(rings), stream))
}

#[derive(Clone, Copy)]
struct CpalOpenOptions {
    prefer_stereo_on_multichannel: bool,
    try_fallbacks: bool,
    pipewire_rate_hint: Option<u32>,
    buffer_duration: HardwareBufferDuration,
}

fn probe_cpal_device_limits(
    device: &cpal::Device,
    default_cfg: Option<&cpal::SupportedStreamConfig>,
) -> (Option<u16>, Vec<u8>) {
    let mut max_ch = default_cfg.map(cpal::SupportedStreamConfig::channels);
    let mut depths = Vec::<u8>::new();
    let mut record_fmt = |fmt: cpal::SampleFormat| {
        let bits = match fmt {
            cpal::SampleFormat::I16 | cpal::SampleFormat::U16 => Some(16),
            cpal::SampleFormat::I24 | cpal::SampleFormat::U24 => Some(24),
            cpal::SampleFormat::I32 | cpal::SampleFormat::U32 | cpal::SampleFormat::F32 => Some(32),
            _ => None,
        };
        if let Some(b) = bits
            && !depths.contains(&b)
        {
            depths.push(b);
        }
    };
    if let Some(cfg) = default_cfg {
        record_fmt(cfg.sample_format());
    }
    if let Ok(ranges) = device.supported_output_configs() {
        for r in ranges {
            max_ch = Some(max_ch.map_or(r.channels(), |cur| cur.max(r.channels())));
            record_fmt(r.sample_format());
        }
    }
    depths.sort_unstable();
    (max_ch, depths)
}

fn cpal_buffer_size_for(
    duration: HardwareBufferDuration,
    sample_rate: u32,
    range: Option<&cpal::SupportedBufferSize>,
) -> cpal::BufferSize {
    let Some(target_ms) = duration.duration_ms() else {
        return cpal::BufferSize::Default;
    };
    let mut frames = ((u64::from(sample_rate.max(1)) * u64::from(target_ms)) / 1000).max(64) as u32;
    if let Some(cpal::SupportedBufferSize::Range { min, max }) = range
        && *min <= *max
        && *max > 0
    {
        frames = frames.clamp(*min, *max);
    }
    cpal::BufferSize::Fixed(frames)
}

#[cfg(target_os = "linux")]
fn parse_pipewire_rate_env() -> Option<u32> {
    let raw = std::env::var("PIPEWIRE_RATE").ok()?;
    let trimmed = raw.trim();
    if let Some((_, rate_part)) = trimmed.split_once('/') {
        return rate_part.trim().parse::<u32>().ok().filter(|&r| r > 0);
    }
    trimmed.parse::<u32>().ok().filter(|&r| r > 0)
}

#[cfg(not(target_os = "linux"))]
fn parse_pipewire_rate_env() -> Option<u32> {
    None
}

fn try_open_device_cpal(
    device: &cpal::Device,
    opts: CpalOpenOptions,
    target: &DriverStreamTarget<'_>,
) -> Result<(OutputPort, OpenedOutputMeta, cpal::Stream), String> {
    let default_cfg = device
        .default_output_config()
        .map_err(|err| err.to_string())?;
    let def_channels = NonZeroU16::new(default_cfg.channels())
        .ok_or_else(|| "Device reported zero channels".to_owned())?;
    let def_sample_rate = NonZeroU32::new(default_cfg.sample_rate())
        .ok_or_else(|| "Device reported zero sample rate".to_owned())?;

    let device_id = device.id().ok().map(|id| id.to_string());
    let desc = device.description().ok();
    let device_name = desc
        .as_ref()
        .map(|d| d.name().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| {
            device_id
                .clone()
                .unwrap_or_else(|| "Audio Output".to_owned())
        });
    let driver_name = normalize_cpal_driver_label(desc.as_ref().and_then(|d| d.driver()));

    let make_meta =
        |channels: NonZeroU16, sample_rate: NonZeroU32, sample_format: cpal::SampleFormat| {
            let (output_bits, output_is_integer, format_label) =
                cpal_bits_and_int_and_label(sample_format);
            OpenedOutputMeta {
                channels,
                sample_rate,
                output_bits,
                output_is_integer,
                is_exclusive: false,
                active_transport: ActiveTransportKind::Pcm,
                format_label,
                device_id: device_id.clone(),
                device_name: device_name.clone(),
                driver_name: driver_name.clone(),
                supports_hardware_volume: false,
            }
        };

    // Honor configured or env PIPEWIRE_RATE sample rate hint when supported on shared backends.
    let rate_hint = opts.pipewire_rate_hint.or_else(parse_pipewire_rate_env);
    if let Some(hint_hz) = rate_hint
        && let Some(hint_sr) = NonZeroU32::new(hint_hz)
        && let Ok(ranges) = device.supported_output_configs()
    {
        let target_ch = if opts.prefer_stereo_on_multichannel && def_channels.get() > 2 {
            2
        } else {
            def_channels.get()
        };
        let mut candidates: Vec<_> = ranges
            .filter(|r| {
                r.channels() == target_ch
                    && hint_hz >= r.min_sample_rate()
                    && hint_hz <= r.max_sample_rate()
            })
            .collect();
        candidates.sort_by(|a, b| b.cmp_default_heuristics(a));
        for sf in candidates {
            let Some(ch) = NonZeroU16::new(sf.channels()) else {
                continue;
            };
            let buf_size =
                cpal_buffer_size_for(opts.buffer_duration, hint_sr.get(), Some(sf.buffer_size()));
            if let Ok((port, stream)) = build_cpal_stream_for_config(
                device,
                ch,
                hint_sr,
                buf_size,
                sf.sample_format(),
                target,
            ) {
                return Ok((port, make_meta(ch, hint_sr, sf.sample_format()), stream));
            }
        }
    }

    // On >2ch multi-channel studio interfaces in Shared mode, prefer a 2ch stream config when
    // playing <=2ch sources if the device exposes one.
    if opts.prefer_stereo_on_multichannel
        && def_channels.get() > 2
        && let Ok(ranges) = device.supported_output_configs()
    {
        let mut stereo_candidates: Vec<_> = ranges.filter(|r| r.channels() == 2).collect();
        stereo_candidates.sort_by(|a, b| b.cmp_default_heuristics(a));
        for sf in stereo_candidates {
            let sr = if def_sample_rate.get() >= sf.min_sample_rate()
                && def_sample_rate.get() <= sf.max_sample_rate()
            {
                def_sample_rate
            } else {
                let Some(max_sr) = NonZeroU32::new(sf.max_sample_rate()) else {
                    continue;
                };
                max_sr
            };
            let Some(ch2) = NonZeroU16::new(2) else {
                continue;
            };
            let buf_size =
                cpal_buffer_size_for(opts.buffer_duration, sr.get(), Some(sf.buffer_size()));
            if let Ok((port, stream)) =
                build_cpal_stream_for_config(device, ch2, sr, buf_size, sf.sample_format(), target)
            {
                return Ok((port, make_meta(ch2, sr, sf.sample_format()), stream));
            }
        }
    }

    let def_buf_size = cpal_buffer_size_for(
        opts.buffer_duration,
        def_sample_rate.get(),
        Some(default_cfg.buffer_size()),
    );
    let initial = build_cpal_stream_for_config(
        device,
        def_channels,
        def_sample_rate,
        def_buf_size,
        default_cfg.sample_format(),
        target,
    );
    match initial {
        Ok((port, stream)) => Ok((
            port,
            make_meta(def_channels, def_sample_rate, default_cfg.sample_format()),
            stream,
        )),
        Err(first_err) => {
            if !opts.try_fallbacks {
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
                    let Some(ch) = NonZeroU16::new(cfg.channels()) else {
                        continue;
                    };
                    let Some(sr) = NonZeroU32::new(cfg.sample_rate()) else {
                        continue;
                    };
                    if let Ok((port, stream)) = build_cpal_stream_for_config(
                        device,
                        ch,
                        sr,
                        cpal::BufferSize::Default,
                        cfg.sample_format(),
                        target,
                    ) {
                        return Ok((port, make_meta(ch, sr, cfg.sample_format()), stream));
                    }
                }
            }
            Err(first_err)
        }
    }
}

fn normalize_cpal_driver_label(raw_driver: Option<&str>) -> String {
    match raw_driver.map(str::trim) {
        Some(d) if d.eq_ignore_ascii_case("coreaudio") => "CoreAudio".to_owned(),
        Some(d) if d.eq_ignore_ascii_case("wasapi") => "WASAPI".to_owned(),
        Some(d) if d.eq_ignore_ascii_case("pipewire") => "PipeWire".to_owned(),
        Some(d) if d.eq_ignore_ascii_case("pulse") || d.eq_ignore_ascii_case("pulseaudio") => {
            "PulseAudio".to_owned()
        }
        Some(d) if d.eq_ignore_ascii_case("alsa") => {
            #[cfg(target_os = "linux")]
            {
                "PipeWire".to_owned()
            }
            #[cfg(not(target_os = "linux"))]
            {
                "ALSA".to_owned()
            }
        }
        Some(d) if !d.is_empty() => d.to_owned(),
        _ => default_driver_label(),
    }
}

fn default_driver_label() -> String {
    #[cfg(target_os = "macos")]
    {
        "CoreAudio".to_owned()
    }
    #[cfg(target_os = "windows")]
    {
        "WASAPI".to_owned()
    }
    #[cfg(target_os = "linux")]
    {
        "PipeWire".to_owned()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        "Audio".to_owned()
    }
}

pub(in crate::player) fn find_cpal_device(
    host: &cpal::Host,
    target_id: &str,
) -> Option<cpal::Device> {
    if let Ok(parsed) = cpal::DeviceId::from_str(target_id)
        && let Some(device) = host.device_by_id(&parsed)
    {
        return Some(device);
    }
    host.output_devices().ok()?.find(|device| {
        device
            .id()
            .ok()
            .is_some_and(|id| id.to_string() == target_id)
    })
}

pub(super) fn current_default_device_id() -> Option<String> {
    let host = cpal::default_host();
    host.default_output_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string())
}

pub(super) fn open_cpal_stream(
    selected_device_id: Option<&str>,
    pause_on_disconnect: bool,
    prefer_stereo_on_multichannel: bool,
    pipewire_rate_hint: Option<u32>,
    buffer_duration: HardwareBufferDuration,
    target: DriverStreamTarget<'_>,
) -> Result<(OutputPort, OpenedOutputMeta, Box<dyn DriverStreamControl>), DeviceOpenError> {
    let host = cpal::default_host();

    if let Some(target_id) = selected_device_id {
        if let Some(device) = find_cpal_device(&host, target_id) {
            return try_open_device_cpal(
                &device,
                CpalOpenOptions {
                    prefer_stereo_on_multichannel,
                    try_fallbacks: true,
                    pipewire_rate_hint,
                    buffer_duration,
                },
                &target,
            )
            .map(|(port, meta, stream)| {
                (
                    port,
                    meta,
                    Box::new(CpalStreamControl { stream }) as Box<dyn DriverStreamControl>,
                )
            })
            .map_err(|err| {
                if pause_on_disconnect {
                    DeviceOpenError::SelectedDeviceOffline {
                        message: format!(
                            "Selected audio output device \"{target_id}\" is unavailable: {err}"
                        ),
                    }
                } else {
                    DeviceOpenError::Unavailable(err)
                }
            });
        }
        if pause_on_disconnect {
            return Err(DeviceOpenError::SelectedDeviceOffline {
                message: format!("Selected audio output device is offline: {target_id}"),
            });
        }
    }

    let initial_err = match host.default_output_device() {
        Some(device) => {
            match try_open_device_cpal(
                &device,
                CpalOpenOptions {
                    prefer_stereo_on_multichannel,
                    try_fallbacks: false,
                    pipewire_rate_hint,
                    buffer_duration,
                },
                &target,
            ) {
                Ok((port, meta, stream)) => {
                    return Ok((
                        port,
                        meta,
                        Box::new(CpalStreamControl { stream }) as Box<dyn DriverStreamControl>,
                    ));
                }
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
            if let Ok((port, meta, stream)) = try_open_device_cpal(
                &device,
                CpalOpenOptions {
                    prefer_stereo_on_multichannel,
                    try_fallbacks: true,
                    pipewire_rate_hint,
                    buffer_duration,
                },
                &target,
            ) {
                return Ok((
                    port,
                    meta,
                    Box::new(CpalStreamControl { stream }) as Box<dyn DriverStreamControl>,
                ));
            }
        }
    }
    Err(DeviceOpenError::Unavailable(initial_err))
}
