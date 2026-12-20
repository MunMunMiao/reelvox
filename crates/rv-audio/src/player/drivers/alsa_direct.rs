//! Linux direct ALSA (`hw:CARD=...,DEV=...`) hardware driver using 100% safe `alsa 0.11` APIs.

use std::num::{NonZeroU16, NonZeroU32};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use alsa::device_name::HintIter;
use alsa::pcm::{Access, Format, HwParams, PCM, State};
use alsa::{Direction, ValueOr};
use rv_core::{ActiveTransportKind, AudioOutputDeviceInfo, MaxHardwareBitDepth};

use super::{
    DesiredHardwareTransport, DeviceOpenError, DriverOpenRequest, DriverStreamControl,
    DriverStreamTarget,
};
use crate::player::Cmd;
use crate::player::output::{OpenedOutputMeta, OutputPort};
use crate::player::render::{RawSilenceProtocol, RawWireEncoding, RtOutput, rt_output};
use crate::player::telemetry::GLOBAL_HARDWARE_OVERRUNS;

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

struct AlsaDirectStream {
    state: Arc<SharedRunState>,
    join: Option<JoinHandle<()>>,
}

impl DriverStreamControl for AlsaDirectStream {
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

impl Drop for AlsaDirectStream {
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

fn is_direct_hw_name(name: &str) -> bool {
    name.starts_with("hw:")
}

fn enumerate_hw_hints() -> Vec<(String, String)> {
    let Ok(hints) = HintIter::new_str(None, "pcm") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for hint in hints {
        if matches!(hint.direction, Some(Direction::Capture)) {
            continue;
        }
        let Some(name) = hint.name else {
            continue;
        };
        if !is_direct_hw_name(&name) {
            continue;
        }
        let label = hint
            .desc
            .as_deref()
            .and_then(|d| d.lines().next())
            .map(|l| format!("{l} ({name})"))
            .unwrap_or_else(|| name.clone());
        out.push((name, label));
    }
    out
}

struct AlsaHwProbe {
    supports_exclusive: bool,
    busy_by_sound_server: bool,
    supports_dop: bool,
    supports_native_dsd: bool,
    max_rate: Option<u32>,
    def_channels: Option<u16>,
    max_channels: Option<u16>,
    supported_rates: Vec<u32>,
    supported_bit_depths: Vec<u8>,
}

fn probe_hw_capabilities(pcm_name: &str) -> AlsaHwProbe {
    let pcm = match PCM::new(pcm_name, Direction::Playback, true) {
        Ok(pcm) => pcm,
        Err(err) => {
            // POSIX EBUSY == 16: endpoint is a valid ALSA `hw:` card currently held by
            // PipeWire / PulseAudio / another exclusive client. Keep it visible & selectable!
            let busy = err.errno() == 16;
            return AlsaHwProbe {
                supports_exclusive: busy,
                busy_by_sound_server: busy,
                supports_dop: false,
                supports_native_dsd: false,
                max_rate: None,
                def_channels: None,
                max_channels: None,
                supported_rates: Vec::new(),
                supported_bit_depths: if busy { vec![16, 24, 32] } else { Vec::new() },
            };
        }
    };
    let Ok(hwp) = HwParams::any(&pcm) else {
        return AlsaHwProbe {
            supports_exclusive: true,
            busy_by_sound_server: false,
            supports_dop: false,
            supports_native_dsd: false,
            max_rate: None,
            def_channels: None,
            max_channels: None,
            supported_rates: Vec::new(),
            supported_bit_depths: Vec::new(),
        };
    };
    let supports_native_dsd = [
        Format::DSDU32BE,
        Format::DSDU32LE,
        Format::DSDU16BE,
        Format::DSDU16LE,
    ]
    .iter()
    .any(|&fmt| hwp.test_format(fmt).is_ok());
    let max_rate = hwp.get_rate_max().ok();
    let supports_dop = max_rate.is_some_and(|r| r >= 176_400)
        && (hwp.test_format(Format::S32LE).is_ok()
            || hwp.test_format(Format::S243LE).is_ok()
            || hwp.test_format(Format::S24LE).is_ok());
    let def_ch = hwp.get_channels_min().ok().map(|c| c.clamp(1, 32) as u16);
    let max_ch = hwp.get_channels_max().ok().map(|c| c.clamp(1, 64) as u16);
    let standard = [
        44_100_u32, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000,
    ];
    let mut supported_rates = Vec::new();
    for rate in standard {
        if hwp.test_rate(rate).is_ok() {
            supported_rates.push(rate);
        }
    }
    let mut supported_bit_depths = Vec::new();
    if hwp.test_format(Format::S16LE).is_ok() {
        supported_bit_depths.push(16);
    }
    if hwp.test_format(Format::S243LE).is_ok() || hwp.test_format(Format::S24LE).is_ok() {
        supported_bit_depths.push(24);
    }
    if hwp.test_format(Format::S32LE).is_ok() || hwp.test_format(Format::FloatLE).is_ok() {
        supported_bit_depths.push(32);
    }
    AlsaHwProbe {
        supports_exclusive: true,
        busy_by_sound_server: false,
        supports_dop,
        supports_native_dsd,
        max_rate,
        def_channels: def_ch,
        max_channels: max_ch,
        supported_rates,
        supported_bit_depths,
    }
}

fn is_hdmi_hw_endpoint(hw_id: &str, label: &str) -> bool {
    hw_id.to_ascii_uppercase().contains("HDMI") || label.to_ascii_uppercase().contains("HDMI")
}

pub(super) fn merge_alsa_direct_devices(devices: &mut Vec<AudioOutputDeviceInfo>) {
    let hw_endpoints = enumerate_hw_hints();
    for dev in devices.iter_mut() {
        if is_direct_hw_name(&dev.id) {
            let probe = probe_hw_capabilities(&dev.id);
            dev.supports_exclusive = probe.supports_exclusive;
            dev.busy_by_sound_server = probe.busy_by_sound_server;
            dev.supports_dop = probe.supports_dop;
            dev.supports_native_dsd = probe.supports_native_dsd;
            if !probe.supported_rates.is_empty() {
                dev.supported_exclusive_rates = probe.supported_rates;
            }
            if !probe.supported_bit_depths.is_empty() {
                dev.supported_bit_depths = probe.supported_bit_depths;
            }
            if probe.max_channels.is_some() {
                dev.max_channels = probe.max_channels;
            }
        }
    }
    for (hw_id, label) in hw_endpoints {
        if devices.iter().any(|d| d.id == hw_id) {
            continue;
        }
        let probe = probe_hw_capabilities(&hw_id);
        if !probe.supports_exclusive {
            continue;
        }
        devices.push(AudioOutputDeviceInfo {
            id: hw_id,
            name: label,
            is_system_default: false,
            default_sample_rate: probe.max_rate,
            default_channels: probe.def_channels,
            default_sample_format: Some("ALSA Direct".to_owned()),
            supports_exclusive: true,
            supports_dop: probe.supports_dop,
            supports_native_dsd: probe.supports_native_dsd,
            supports_hardware_volume: false,
            supported_exclusive_rates: probe.supported_rates,
            supported_bit_depths: probe.supported_bit_depths,
            max_channels: probe.max_channels.or(probe.def_channels),
            busy_by_sound_server: probe.busy_by_sound_server,
        });
    }
}

pub(super) fn supported_sample_rates(selected_device_id: Option<&str>) -> Vec<u32> {
    let target = selected_device_id
        .filter(|id| is_direct_hw_name(id))
        .map(ToOwned::to_owned)
        .or_else(|| pick_default_hw_endpoint(&enumerate_hw_hints()).map(|(id, _)| id));
    let Some(pcm_name) = target else {
        return Vec::new();
    };
    let Ok(pcm) = PCM::new(&pcm_name, Direction::Playback, true) else {
        return Vec::new();
    };
    let Ok(hwp) = HwParams::any(&pcm) else {
        return Vec::new();
    };
    let standard = [
        44_100_u32, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000,
    ];
    let mut out = Vec::new();
    for rate in standard {
        if hwp.test_rate(rate).is_ok() {
            out.push(rate);
        }
    }
    out
}

#[derive(Clone, Copy)]
enum AlsaNegotiatedFormat {
    Raw {
        format: Format,
        encoding: RawWireEncoding,
        msb_aligned_dop: bool,
        native_dsd_u16_split: bool,
        bits: u8,
        active: ActiveTransportKind,
    },
    Float32,
}

fn alsa_err_to_open(err: alsa::Error, context: &str) -> DeviceOpenError {
    // POSIX EBUSY == 16 on Linux.
    if err.errno() == 16 {
        return DeviceOpenError::DeviceBusy(format!("{context}: device busy ({err})"));
    }
    DeviceOpenError::Unavailable(format!("{context}: {err}"))
}

fn try_configure_alsa(
    pcm: &PCM,
    req: &DriverOpenRequest,
    cand: AlsaNegotiatedFormat,
) -> Result<(u32, u16, usize), DeviceOpenError> {
    let hwp = HwParams::any(pcm).map_err(|e| DeviceOpenError::Unavailable(e.to_string()))?;
    hwp.set_access(Access::RWInterleaved)
        .map_err(|e| DeviceOpenError::UnsupportedFormat(e.to_string()))?;

    let (fmt, target_rate) = match cand {
        AlsaNegotiatedFormat::Raw {
            format,
            native_dsd_u16_split,
            ..
        } => {
            let sr = if native_dsd_u16_split {
                req.sample_rate.get().saturating_mul(2)
            } else {
                req.sample_rate.get()
            };
            (format, sr)
        }
        AlsaNegotiatedFormat::Float32 => (Format::FloatLE, req.sample_rate.get()),
    };

    hwp.set_format(fmt)
        .map_err(|e| DeviceOpenError::UnsupportedFormat(e.to_string()))?;
    let ch = hwp
        .set_channels_near(u32::from(req.channels.get()))
        .map_err(|e| DeviceOpenError::UnsupportedFormat(e.to_string()))?;
    hwp.test_rate(target_rate)
        .map_err(|e| DeviceOpenError::UnsupportedFormat(e.to_string()))?;
    let actual_rate = hwp
        .set_rate_near(target_rate, ValueOr::Nearest)
        .map_err(|e| DeviceOpenError::UnsupportedFormat(e.to_string()))?;
    if actual_rate != target_rate {
        return Err(DeviceOpenError::UnsupportedFormat(format!(
            "ALSA hardware rate snapped from {target_rate} Hz to {actual_rate} Hz"
        )));
    }

    let (target_buf_frames, period_frames) = if let Some(ms) = req.buffer_duration.duration_ms() {
        let total = ((u64::from(actual_rate) * u64::from(ms)) / 1000).clamp(256, 65_536)
            as alsa::pcm::Frames;
        let per = (total / 4).clamp(64, 4096);
        (total, per)
    } else {
        let per = (actual_rate / 50).clamp(256, 4096) as alsa::pcm::Frames;
        (per.saturating_mul(4), per)
    };
    let period = hwp
        .set_period_size_near(period_frames, ValueOr::Nearest)
        .unwrap_or(period_frames);
    let _ = hwp.set_buffer_size_near(target_buf_frames.max(period.saturating_mul(2)));
    pcm.hw_params(&hwp)
        .map_err(|e| alsa_err_to_open(e, "applying ALSA hw_params"))?;
    pcm.prepare()
        .map_err(|e| DeviceOpenError::Unavailable(e.to_string()))?;

    Ok((
        actual_rate,
        ch.clamp(1, u32::from(u16::MAX)) as u16,
        period as usize,
    ))
}

fn negotiate_alsa_candidates(req: &DriverOpenRequest) -> Vec<AlsaNegotiatedFormat> {
    match req.transport {
        DesiredHardwareTransport::NativeDsd => vec![
            AlsaNegotiatedFormat::Raw {
                format: Format::DSDU32BE,
                encoding: RawWireEncoding::Be32,
                msb_aligned_dop: true,
                native_dsd_u16_split: false,
                bits: 1,
                active: ActiveTransportKind::NativeDsd,
            },
            AlsaNegotiatedFormat::Raw {
                format: Format::DSDU32LE,
                encoding: RawWireEncoding::Le32,
                msb_aligned_dop: true,
                native_dsd_u16_split: false,
                bits: 1,
                active: ActiveTransportKind::NativeDsd,
            },
            AlsaNegotiatedFormat::Raw {
                format: Format::DSDU16BE,
                encoding: RawWireEncoding::Be16Low,
                msb_aligned_dop: true,
                native_dsd_u16_split: true,
                bits: 1,
                active: ActiveTransportKind::NativeDsd,
            },
            AlsaNegotiatedFormat::Raw {
                format: Format::DSDU16LE,
                encoding: RawWireEncoding::Le16Low,
                msb_aligned_dop: true,
                native_dsd_u16_split: true,
                bits: 1,
                active: ActiveTransportKind::NativeDsd,
            },
        ],
        DesiredHardwareTransport::Dop => vec![
            AlsaNegotiatedFormat::Raw {
                format: Format::S32LE,
                encoding: RawWireEncoding::Le32,
                msb_aligned_dop: true,
                native_dsd_u16_split: false,
                bits: 24,
                active: ActiveTransportKind::Dop,
            },
            AlsaNegotiatedFormat::Raw {
                format: Format::S24LE,
                encoding: RawWireEncoding::Le32,
                msb_aligned_dop: false,
                native_dsd_u16_split: false,
                bits: 24,
                active: ActiveTransportKind::Dop,
            },
            AlsaNegotiatedFormat::Raw {
                format: Format::S243LE,
                encoding: RawWireEncoding::Packed24Msb,
                msb_aligned_dop: true,
                native_dsd_u16_split: false,
                bits: 24,
                active: ActiveTransportKind::Dop,
            },
        ],
        DesiredHardwareTransport::IntegerPcm { bit_depth } => {
            let max_bits = match req.max_bit_depth {
                MaxHardwareBitDepth::Bit16 => 16_u8,
                MaxHardwareBitDepth::Bit24 => 24_u8,
                _ => 32_u8,
            };
            let eff_bits = bit_depth.min(max_bits);
            let mut list = Vec::new();
            if eff_bits <= 16 {
                list.push(AlsaNegotiatedFormat::Raw {
                    format: Format::S16LE,
                    encoding: RawWireEncoding::Int16Top,
                    msb_aligned_dop: true,
                    native_dsd_u16_split: false,
                    bits: 16,
                    active: ActiveTransportKind::Pcm,
                });
            }
            if max_bits >= 24 && eff_bits <= 24 {
                list.push(AlsaNegotiatedFormat::Raw {
                    format: Format::S243LE,
                    encoding: RawWireEncoding::Packed24Msb,
                    msb_aligned_dop: true,
                    native_dsd_u16_split: false,
                    bits: 24,
                    active: ActiveTransportKind::Pcm,
                });
                list.push(AlsaNegotiatedFormat::Raw {
                    format: Format::S24LE,
                    encoding: RawWireEncoding::Le32,
                    msb_aligned_dop: false,
                    native_dsd_u16_split: false,
                    bits: 24,
                    active: ActiveTransportKind::Pcm,
                });
            }
            if max_bits >= 32 {
                list.push(AlsaNegotiatedFormat::Raw {
                    format: Format::S32LE,
                    encoding: RawWireEncoding::Le32,
                    msb_aligned_dop: true,
                    native_dsd_u16_split: false,
                    bits: 32,
                    active: ActiveTransportKind::Pcm,
                });
            }
            if max_bits >= 24 && eff_bits > 24 {
                list.push(AlsaNegotiatedFormat::Raw {
                    format: Format::S243LE,
                    encoding: RawWireEncoding::Packed24Msb,
                    msb_aligned_dop: true,
                    native_dsd_u16_split: false,
                    bits: 24,
                    active: ActiveTransportKind::Pcm,
                });
                list.push(AlsaNegotiatedFormat::Raw {
                    format: Format::S24LE,
                    encoding: RawWireEncoding::Le32,
                    msb_aligned_dop: false,
                    native_dsd_u16_split: false,
                    bits: 24,
                    active: ActiveTransportKind::Pcm,
                });
            }
            if eff_bits > 16 {
                list.push(AlsaNegotiatedFormat::Raw {
                    format: Format::S16LE,
                    encoding: RawWireEncoding::Int16Top,
                    msb_aligned_dop: true,
                    native_dsd_u16_split: false,
                    bits: 16,
                    active: ActiveTransportKind::Pcm,
                });
            }
            list
        }
        DesiredHardwareTransport::FloatPcm => vec![
            AlsaNegotiatedFormat::Float32,
            AlsaNegotiatedFormat::Raw {
                format: Format::S32LE,
                encoding: RawWireEncoding::Le32,
                msb_aligned_dop: true,
                native_dsd_u16_split: false,
                bits: 32,
                active: ActiveTransportKind::Pcm,
            },
            AlsaNegotiatedFormat::Raw {
                format: Format::S16LE,
                encoding: RawWireEncoding::Int16Top,
                msb_aligned_dop: true,
                native_dsd_u16_split: false,
                bits: 16,
                active: ActiveTransportKind::Pcm,
            },
        ],
    }
}

fn pick_default_hw_endpoint(hw_list: &[(String, String)]) -> Option<(String, String)> {
    hw_list
        .iter()
        .find(|(id, label)| !is_hdmi_hw_endpoint(id, label))
        .or_else(|| hw_list.first())
        .cloned()
}

pub(super) fn open_alsa_direct(
    req: &DriverOpenRequest,
    target: DriverStreamTarget<'_>,
) -> Result<(OutputPort, OpenedOutputMeta, Box<dyn DriverStreamControl>), DeviceOpenError> {
    let hw_list = enumerate_hw_hints();
    let (pcm_name, device_label) = match req.selected_device_id.as_deref() {
        Some(id) if is_direct_hw_name(id) => {
            let label = hw_list
                .iter()
                .find(|(hw, _)| hw == id)
                .map(|(_, l)| l.clone())
                .unwrap_or_else(|| id.to_owned());
            (id.to_owned(), label)
        }
        Some(other) => {
            return Err(DeviceOpenError::UnsupportedFormat(format!(
                "Selected endpoint \"{other}\" is not a direct ALSA hw:CARD=...,DEV=... device"
            )));
        }
        None => pick_default_hw_endpoint(&hw_list).ok_or_else(|| {
            DeviceOpenError::Unavailable("No ALSA hw: playback device found".to_owned())
        })?,
    };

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
        .name("rv-alsa-direct".to_owned())
        .spawn(move || {
            let pcm = match PCM::new(&pcm_name, Direction::Playback, false) {
                Ok(p) => p,
                Err(err) => {
                    let _ = init_tx.send(Err(alsa_err_to_open(err, &pcm_name)));
                    return;
                }
            };

            let candidates = negotiate_alsa_candidates(&req_clone);
            let mut chosen = None;
            let mut last_err =
                DeviceOpenError::UnsupportedFormat("No compatible ALSA hardware format".to_owned());
            for cand in candidates {
                match try_configure_alsa(&pcm, &req_clone, cand) {
                    Ok((actual_sr, actual_ch, period_frames)) => {
                        chosen = Some((cand, actual_sr, actual_ch, period_frames));
                        break;
                    }
                    Err(err) => {
                        if matches!(err, DeviceOpenError::DeviceBusy(_)) {
                            let _ = init_tx.send(Err(err));
                            return;
                        }
                        last_err = err;
                    }
                }
            }
            let Some((cand, actual_sr, actual_ch, period_frames)) = chosen else {
                let _ = init_tx.send(Err(last_err));
                return;
            };

            let ch_nz = NonZeroU16::new(actual_ch).unwrap_or(req_clone.channels);
            // Keep logical voice clock at req_clone.sample_rate when using DSDU16 split so
            // `VoicePayload::BitPerfectRaw` matches the 4-byte-per-word feeder stream cleanly.
            let voice_sr = match cand {
                AlsaNegotiatedFormat::Raw {
                    native_dsd_u16_split: true,
                    ..
                } => req_clone.sample_rate,
                _ => NonZeroU32::new(actual_sr).unwrap_or(req_clone.sample_rate),
            };

            let (rings, mut rt) = rt_output(
                tap_hub.as_ref(),
                dither_mode,
                usize::from(ch_nz.get()),
                voice_sr.get(),
            );

            let (active_transport, output_bits, output_is_integer, format_label) = match cand {
                AlsaNegotiatedFormat::Raw {
                    msb_aligned_dop,
                    bits,
                    active,
                    ..
                } => {
                    let proto = match active {
                        ActiveTransportKind::NativeDsd => RawSilenceProtocol::NativeDsd0x69,
                        ActiveTransportKind::Dop => RawSilenceProtocol::DopAlternating0x05Fa0x69 {
                            msb_aligned_in_32: msb_aligned_dop,
                        },
                        _ => RawSilenceProtocol::PcmZero,
                    };
                    rt.set_idle_raw_protocol(proto, usize::from(ch_nz.get()));
                    let label = match active {
                        ActiveTransportKind::NativeDsd => "Native DSD 1-bit".to_owned(),
                        ActiveTransportKind::Dop => "DoP 24-bit".to_owned(),
                        _ => format!("{bits}-bit Int"),
                    };
                    (active, bits, true, label)
                }
                AlsaNegotiatedFormat::Float32 => (
                    ActiveTransportKind::Pcm,
                    32,
                    false,
                    "32-bit Float".to_owned(),
                ),
            };

            let meta = OpenedOutputMeta {
                channels: ch_nz,
                sample_rate: voice_sr,
                output_bits,
                output_is_integer,
                is_exclusive: true,
                active_transport,
                format_label,
                device_id: Some(pcm_name.clone()),
                device_name: device_label,
                driver_name: "ALSA Direct".to_owned(),
                supports_hardware_volume: false,
            };

            if init_tx.send(Ok((OutputPort::new(rings), meta))).is_err() {
                return;
            }

            alsa_render_loop(
                pcm,
                cand,
                period_frames,
                usize::from(ch_nz.get()),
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
            Box::new(AlsaDirectStream {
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
                "ALSA direct worker exited during initialization".to_owned(),
            ))
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "ALSA render thread owns pre-allocated period buffers for zero-allocation playback"
)]
fn alsa_render_loop(
    pcm: PCM,
    cand: AlsaNegotiatedFormat,
    period_frames: usize,
    channels: usize,
    mut rt: RtOutput,
    state: Arc<SharedRunState>,
    callbacks: Arc<AtomicU64>,
    hardware_overruns: Arc<AtomicU64>,
    cmd_tx: mpsc::Sender<Cmd>,
) {
    let bps = match cand {
        AlsaNegotiatedFormat::Raw { encoding, .. } => encoding.bytes_per_sample(),
        AlsaNegotiatedFormat::Float32 => 4,
    };
    let mut byte_buf = vec![0_u8; period_frames.saturating_mul(channels).saturating_mul(bps)];
    let mut u32_buf = vec![0_u32; period_frames.saturating_mul(channels)];
    let mut f32_buf = vec![0.0_f32; period_frames.saturating_mul(channels)];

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

        if pcm.state() == State::Suspended || pcm.state() == State::Setup {
            let _ = pcm.prepare();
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

            callbacks.fetch_add(1, Ordering::Relaxed);
            match cand {
                AlsaNegotiatedFormat::Raw {
                    encoding,
                    native_dsd_u16_split: true,
                    ..
                } => {
                    // Render 32 DSD bits per word and split into 2 hardware DSDU16 frames
                    // (high 16 bits then low 16 bits) per channel.
                    let word_frames = (period_frames / 2).max(1);
                    let word_count = word_frames.saturating_mul(channels);
                    rt.render_raw_u32_with_delay(&mut u32_buf[..word_count], Duration::ZERO);
                    let be = matches!(encoding, RawWireEncoding::Be16Low);
                    let mut out_off = 0usize;
                    for frame in u32_buf[..word_count].chunks_exact(channels) {
                        for &w in frame {
                            let hi = (w >> 16) as u16;
                            let bytes = if be {
                                hi.to_be_bytes()
                            } else {
                                hi.to_le_bytes()
                            };
                            byte_buf[out_off..out_off + 2].copy_from_slice(&bytes);
                            out_off += 2;
                        }
                        for &w in frame {
                            let lo = (w & 0xFFFF) as u16;
                            let bytes = if be {
                                lo.to_be_bytes()
                            } else {
                                lo.to_le_bytes()
                            };
                            byte_buf[out_off..out_off + 2].copy_from_slice(&bytes);
                            out_off += 2;
                        }
                    }
                    if let Err(err) =
                        write_alsa_bytes(&pcm, &byte_buf[..out_off], &hardware_overruns)
                    {
                        if is_disconnect_err(&err) {
                            let _ = cmd_tx.send(Cmd::DeviceDisconnected);
                            break;
                        }
                    }
                }
                AlsaNegotiatedFormat::Raw { encoding, .. } => {
                    rt.render_raw_bytes_with_delay(&mut byte_buf, encoding, Duration::ZERO);
                    if let Err(err) = write_alsa_bytes(&pcm, &byte_buf, &hardware_overruns) {
                        if is_disconnect_err(&err) {
                            let _ = cmd_tx.send(Cmd::DeviceDisconnected);
                            break;
                        }
                    }
                }
                AlsaNegotiatedFormat::Float32 => {
                    rt.render_with_delay(&mut f32_buf, Duration::ZERO);
                    if let Ok(io) = pcm.io_f32() {
                        let mut written = 0usize;
                        while written < f32_buf.len() {
                            match io.writei(&f32_buf[written..]) {
                                Ok(frames) => written += frames.saturating_mul(channels),
                                Err(err) => {
                                    if is_disconnect_err(&err) {
                                        let _ = cmd_tx.send(Cmd::DeviceDisconnected);
                                        return;
                                    }
                                    hardware_overruns.fetch_add(1, Ordering::Relaxed);
                                    GLOBAL_HARDWARE_OVERRUNS.fetch_add(1, Ordering::Relaxed);
                                    if pcm.try_recover(err, true).is_err() {
                                        let _ = pcm.prepare();
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        let _ = pcm.drop();
    }
}

fn write_alsa_bytes(
    pcm: &PCM,
    mut bytes: &[u8],
    hardware_overruns: &Arc<AtomicU64>,
) -> Result<(), alsa::Error> {
    let io = pcm.io_bytes();
    while !bytes.is_empty() {
        match io.writei(bytes) {
            Ok(frames_bytes) => {
                // `io_bytes().writei` returns frames written? No: check frame count via pcm.bytes_to_frames,
                // wait: alsa::pcm::IO::<u8>::writei takes &[u8] where 1 sample = 1 byte, so `frames`
                // returned is byte count only if configured; actually `io_bytes` uses hw_params frame
                // size internally so `writei` returns hardware frames! Convert via `frames_to_bytes`.
                let consumed = pcm.frames_to_bytes(frames_bytes as alsa::pcm::Frames) as usize;
                let step = consumed.max(1).min(bytes.len());
                bytes = &bytes[step..];
            }
            Err(err) => {
                if is_disconnect_err(&err) {
                    return Err(err);
                }
                hardware_overruns.fetch_add(1, Ordering::Relaxed);
                GLOBAL_HARDWARE_OVERRUNS.fetch_add(1, Ordering::Relaxed);
                pcm.try_recover(err, true)?;
            }
        }
    }
    Ok(())
}

fn is_disconnect_err(err: &alsa::Error) -> bool {
    // ENODEV == 19, EBADFD == 77
    matches!(err.errno(), 19 | 77)
}
