use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rv_codec::sacd::{SacdAreaMetadata, read_sacd_disc_toc};
use rv_codec::{
    AudioDecoder, AudioStreamEncoder, CodecError, CodecErrorCode, CodecOpenOptions,
    DecoderRegistry, LogicalTrackSource, SampleBuffer, open_aiff_encoder, open_dsf_encoder,
    open_flac_encoder, open_w64_encoder, open_wav_rf64_encoder, open_wavpack_dsd_encoder,
};
use rv_core::{
    AacEncoderPreference, AudioSampleFormat, AudioStreamSpec, DitherMode, DspChainNode,
    DspProcessorConfig, FlacEncoderPreference, LoudnessNormMode, MAX_CONVOLVER_IR_FRAMES,
    PcmEncoderPreference, SacdAreaKind, TranscodeBitrateMode, TranscodeDspSelection,
    TranscodeEncoderChoice, TranscodePresetConfig, TranscodePresetId, TranscodeTargetBitDepth,
    TranscodeTargetFormat, VirtualSubtrackLocator,
};
use rv_dsp::{
    ConvolverIrData, DitherQuantizer, DsdFirDecimator, LoudnessAnalyzer, OfflineDspChain,
    SampleSlice, TrackLoudnessContext, samples_to_f64,
};
use rv_taglib::TaglibPicture;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::binaries::{probe_ffmpeg_capabilities, resolve_ffmpeg_binary, resolve_ffprobe_binary};
use crate::metadata_edit::detect_image_mime;
use crate::support::{path_to_string, read_disc_folder_artwork};
use crate::transcoder::{
    ReapGuard, SourceTagSnapshot, TemporaryOutput, TranscodeError, TranscodeFileRequest,
    preset_id_to_target_format, resolve_request_dsp_nodes,
};

const PIPE_CHANNEL_CAPACITY: usize = 4;

fn map_codec_err(err: CodecError) -> TranscodeError {
    match err.code {
        CodecErrorCode::Cancelled => TranscodeError::cancelled(err.message),
        CodecErrorCode::Io => TranscodeError::io(err.message),
        CodecErrorCode::UnsupportedFormat | CodecErrorCode::UnsupportedBitstreamInWav => {
            TranscodeError::invalid_input(err.message)
        }
        _ => TranscodeError::failed(err.message),
    }
}

fn check_cancelled(cancel: Option<&Arc<AtomicBool>>) -> Result<(), TranscodeError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        Err(TranscodeError::cancelled("Transcode aborted"))
    } else {
        Ok(())
    }
}

pub(super) fn build_sacd_source_snapshot(
    source_abs: &Path,
    request: &TranscodeFileRequest,
) -> Option<SourceTagSnapshot> {
    let disc = read_sacd_disc_toc(source_abs).ok()?;
    let (target_area, target_track_no) = match request.subtrack {
        Some(VirtualSubtrackLocator::Sacd { area, track_no }) => (area, track_no),
        _ => {
            let area: &SacdAreaMetadata = disc
                .areas
                .iter()
                .find(|a| a.area == SacdAreaKind::Stereo && !a.tracks.is_empty())
                .or_else(|| disc.areas.iter().find(|a| !a.tracks.is_empty()))?;
            let track_no = area.tracks.first().map_or(1, |t| t.track_no);
            (area.area, track_no)
        }
    };
    let area = disc
        .areas
        .iter()
        .find(|a| a.area == target_area)
        .or_else(|| disc.areas.iter().find(|a| !a.tracks.is_empty()))?;
    let track = area
        .tracks
        .iter()
        .find(|t| t.track_no == target_track_no)
        .or_else(|| area.tracks.first())?;

    let mut properties = BTreeMap::new();
    if let Some(title) = &track.title {
        properties.insert("TITLE".to_owned(), vec![title.clone()]);
    }
    let artist = track
        .performer
        .as_deref()
        .or(disc.album_artist.as_deref())
        .or(disc.disc_artist.as_deref());
    if let Some(artist) = artist {
        properties.insert("ARTIST".to_owned(), vec![artist.to_owned()]);
    }
    if let Some(album) = disc.album_title.as_deref().or(disc.disc_title.as_deref()) {
        properties.insert("ALBUM".to_owned(), vec![album.to_owned()]);
    }
    if let Some(album_artist) = disc.album_artist.as_deref().or(disc.disc_artist.as_deref()) {
        properties.insert("ALBUMARTIST".to_owned(), vec![album_artist.to_owned()]);
    }
    if let Some(genre) = track.genre.as_deref().or(disc.genre.as_deref()) {
        properties.insert("GENRE".to_owned(), vec![genre.to_owned()]);
    }
    if let Some(year) = disc.year {
        properties.insert("DATE".to_owned(), vec![year.to_string()]);
    }
    properties.insert("TRACKNUMBER".to_owned(), vec![track.track_no.to_string()]);
    properties.insert("TRACKTOTAL".to_owned(), vec![area.tracks.len().to_string()]);
    if let Some(disc_no) = disc.disc_number {
        properties.insert("DISCNUMBER".to_owned(), vec![disc_no.to_string()]);
    }
    if let Some(disc_total) = disc.total_discs {
        properties.insert("DISCTOTAL".to_owned(), vec![disc_total.to_string()]);
    }
    if let Some(isrc) = &track.isrc {
        properties.insert("ISRC".to_owned(), vec![isrc.clone()]);
    }
    if let Some(composer) = &track.composer {
        properties.insert("COMPOSER".to_owned(), vec![composer.clone()]);
    }
    if let Some(publisher) = &disc.publisher {
        properties.insert("PUBLISHER".to_owned(), vec![publisher.clone()]);
    }

    let pictures = fallback_pictures(source_abs, request);
    Some(SourceTagSnapshot {
        properties,
        pictures,
    })
}

pub(super) fn fallback_pictures(
    source_abs: &Path,
    request: &TranscodeFileRequest,
) -> Vec<TaglibPicture> {
    if let Some(bytes) = &request.fallback_cover_bytes
        && !bytes.is_empty()
    {
        let mime = request
            .fallback_cover_mime
            .clone()
            .or_else(|| detect_image_mime(bytes).map(str::to_owned))
            .unwrap_or_else(|| "image/jpeg".to_owned());
        return vec![TaglibPicture {
            data: bytes.clone(),
            mime_type: mime,
            description: "Front Cover".to_owned(),
            picture_type: "Front Cover".to_owned(),
        }];
    }
    if let Some((bytes, mime)) = read_disc_folder_artwork(source_abs) {
        return vec![TaglibPicture {
            data: bytes,
            mime_type: mime.to_owned(),
            description: "Front Cover".to_owned(),
            picture_type: "Front Cover".to_owned(),
        }];
    }
    Vec::new()
}

pub(super) fn open_source_decoder(
    source_abs: &Path,
    request: &TranscodeFileRequest,
) -> Result<Box<dyn AudioDecoder>, TranscodeError> {
    check_cancelled(request.cancel.as_ref())?;
    let logical_source = LogicalTrackSource {
        path: source_abs.to_path_buf(),
        container_hint: None,
        codec_hint: None,
        cue_start_ms: request.time_range.as_ref().map(|r| r.start_ms),
        cue_end_ms: request.time_range.as_ref().and_then(|r| r.end_ms),
        subtrack: request.subtrack,
    };
    let ffmpeg_path = request
        .ffmpeg_path
        .clone()
        .or_else(|| resolve_ffmpeg_binary().ok());
    let ffprobe_path = resolve_ffprobe_binary().ok();
    let codec_opts = CodecOpenOptions {
        preferences: request.decoder_preferences,
        known_spec: None,
        ffmpeg_path,
        ffprobe_path,
        cancel: None,
    };
    let opened = DecoderRegistry::open(&logical_source, &codec_opts).map_err(map_codec_err)?;
    Ok(opened.decoder)
}

#[derive(Debug, Clone)]
enum TargetBackend {
    PureRustDsf,
    PureRustWavPackDsd,
    PureRustFlac { compression_level: u8 },
    PureRustWav,
    PureRustAiff,
    PureRustW64,
    FfmpegStdin { args: Vec<String> },
}

#[derive(Debug, Clone)]
struct PipelinePlan {
    is_dsd_source: bool,
    fast_path_dsd: bool,
    decimated_rate_hz: u32,
    target_rate_hz: u32,
    target_format: AudioSampleFormat,
    dither_mode: DitherMode,
    dsd_pcm_gain_db: i8,
    backend: TargetBackend,
}

fn choose_dsd_decimated_rate(
    source_dsd_hz: u32,
    requested_hz: Option<u32>,
    target_fmt: TranscodeTargetFormat,
) -> Result<u32, TranscodeError> {
    let valid_ratio = |target_hz: u32| -> bool {
        target_hz > 0
            && source_dsd_hz.is_multiple_of(target_hz)
            && matches!(source_dsd_hz / target_hz, 8 | 16 | 32 | 64 | 128)
    };
    if let Some(req) = requested_hz
        && valid_ratio(req)
    {
        return Ok(req);
    }
    if matches!(
        target_fmt,
        TranscodeTargetFormat::Mp3 | TranscodeTargetFormat::Aac
    ) && requested_hz.is_none()
    {
        for candidate in [44_100_u32, 48_000, 88_200, 96_000, 176_400, 192_000] {
            if valid_ratio(candidate) {
                return Ok(candidate);
            }
        }
    }
    for candidate in [
        88_200_u32, 96_000, 176_400, 192_000, 352_800, 384_000, 44_100, 48_000,
    ] {
        if valid_ratio(candidate) {
            return Ok(candidate);
        }
    }
    Err(TranscodeError::invalid_input(format!(
        "Unsupported DSD clock rate for decimation: {source_dsd_hz} Hz"
    )))
}

fn resolve_ffmpeg_for_encode(request: &TranscodeFileRequest) -> Result<PathBuf, TranscodeError> {
    match &request.ffmpeg_path {
        Some(path) => Ok(path.clone()),
        None => resolve_ffmpeg_binary().map_err(|error| TranscodeError::io(error.to_string())),
    }
}

pub(crate) fn select_aac_encoder(
    ffmpeg: &Path,
    pref: AacEncoderPreference,
    target_rate_hz: u32,
) -> String {
    if pref == AacEncoderPreference::Ffmpeg || target_rate_hz > 48_000 {
        return "aac".to_owned();
    }
    let caps = probe_ffmpeg_capabilities(Some(ffmpeg));
    if cfg!(target_os = "macos") && caps.as_ref().is_some_and(|c| c.encoders.contains("aac_at")) {
        return "aac_at".to_owned();
    }
    if cfg!(target_os = "windows") && caps.as_ref().is_some_and(|c| c.encoders.contains("aac_mf")) {
        return "aac_mf".to_owned();
    }
    "aac".to_owned()
}

fn verify_ffmpeg_target(
    ffmpeg: &Path,
    encoder: Option<&str>,
    muxer: &str,
) -> Result<(), TranscodeError> {
    if let Some(caps) = probe_ffmpeg_capabilities(Some(ffmpeg)) {
        if let Some(enc) = encoder
            && !caps.encoders.is_empty()
            && !caps.encoders.contains(enc)
        {
            return Err(TranscodeError::failed(format!(
                "ffmpeg binary does not support '{enc}' encoder"
            )));
        }
        if !caps.muxers.is_empty() && !caps.muxers.contains(muxer) {
            return Err(TranscodeError::failed(format!(
                "ffmpeg binary does not support '{muxer}' muxer"
            )));
        }
    }
    Ok(())
}

pub(super) fn should_bake_active_dsp(request: &TranscodeFileRequest) -> bool {
    if let Some(cfg) = &request.preset_config
        && matches!(cfg.dsp_selection, TranscodeDspSelection::Preset { .. })
    {
        return true;
    }
    request.mastering.bake_active_dsp
        && (request.dsp_nodes.iter().any(|n| n.enabled)
            || request.decoder_preferences.auto_cd_deemphasis
            || request.decoder_preferences.auto_hdcd_expand)
}

fn build_aac_args_for_preset(
    ffmpeg: &Path,
    cfg: &TranscodePresetConfig,
    fallback_pref: AacEncoderPreference,
    target_rate_hz: u32,
) -> Vec<String> {
    let pref = match cfg.encoder {
        TranscodeEncoderChoice::Ffmpeg => AacEncoderPreference::Ffmpeg,
        TranscodeEncoderChoice::PlatformNative => AacEncoderPreference::PlatformNative,
        TranscodeEncoderChoice::Auto | TranscodeEncoderChoice::PureRust => fallback_pref,
    };
    let encoder = select_aac_encoder(ffmpeg, pref, target_rate_hz);
    let mut args = vec!["-c:a".to_owned(), encoder.clone()];
    match cfg.bitrate_mode {
        TranscodeBitrateMode::Cbr => {
            let kbps = cfg.bitrate_kbps.clamp(32, 512);
            args.push("-b:a".to_owned());
            args.push(format!("{kbps}k"));
        }
        TranscodeBitrateMode::Vbr => {
            if encoder == "aac_at" {
                args.push("-q:a".to_owned());
                args.push(cfg.vbr_quality.min(14).to_string());
            } else {
                let kbps = cfg.bitrate_kbps.clamp(32, 512);
                args.push("-b:a".to_owned());
                args.push(format!("{kbps}k"));
            }
        }
    }
    args.extend([
        "-movflags".to_owned(),
        "+faststart".to_owned(),
        "-f".to_owned(),
        "mp4".to_owned(),
    ]);
    args
}

fn build_mp3_args_for_preset(cfg: &TranscodePresetConfig) -> Vec<String> {
    let mut args = vec!["-c:a".to_owned(), "libmp3lame".to_owned()];
    match cfg.bitrate_mode {
        TranscodeBitrateMode::Cbr => {
            let kbps = cfg.bitrate_kbps.clamp(32, 320);
            args.push("-b:a".to_owned());
            args.push(format!("{kbps}k"));
        }
        TranscodeBitrateMode::Vbr => {
            args.push("-q:a".to_owned());
            args.push(cfg.vbr_quality.min(9).to_string());
        }
    }
    args.extend([
        "-compression_level".to_owned(),
        cfg.compression_level.min(9).to_string(),
        "-write_xing".to_owned(),
        "1".to_owned(),
        "-f".to_owned(),
        "mp3".to_owned(),
    ]);
    args
}

fn build_opus_args_for_preset(cfg: &TranscodePresetConfig) -> Vec<String> {
    let kbps = cfg.bitrate_kbps.clamp(16, 510);
    let vbr = match cfg.bitrate_mode {
        TranscodeBitrateMode::Vbr => "on",
        TranscodeBitrateMode::Cbr => "off",
    };
    vec![
        "-c:a".to_owned(),
        "libopus".to_owned(),
        "-b:a".to_owned(),
        format!("{kbps}k"),
        "-vbr".to_owned(),
        vbr.to_owned(),
        "-compression_level".to_owned(),
        cfg.compression_level.min(10).to_string(),
        "-application".to_owned(),
        "audio".to_owned(),
        "-f".to_owned(),
        "opus".to_owned(),
    ]
}

fn build_pipeline_plan(
    spec: &AudioStreamSpec,
    request: &TranscodeFileRequest,
    resolved_nodes: &[DspChainNode],
    post_dsp_rate_hz: Option<u32>,
) -> Result<PipelinePlan, TranscodeError> {
    let target_fmt = request.preset_config.as_ref().map_or_else(
        || preset_id_to_target_format(request.preset_id),
        |c| c.format,
    );
    let has_active_user_nodes = resolved_nodes.iter().any(|n| n.enabled);
    let is_dsd_source = spec.sample_format.is_dsd();

    if target_fmt == TranscodeTargetFormat::Dsf && !is_dsd_source {
        return Err(TranscodeError::invalid_input(
            "Cannot transcode PCM source to DSF; DSF output requires a 1-bit DSD source",
        ));
    }

    let requested_rate_hz = request
        .preset_config
        .as_ref()
        .and_then(|c| c.target_sample_rate_hz)
        .or(request.mastering.target_sample_rate_hz);
    let requested_bit_depth = request
        .preset_config
        .as_ref()
        .and_then(|c| c.target_bit_depth)
        .or(request.mastering.target_bit_depth);
    let effective_dither = request.mastering.dither_mode.unwrap_or_else(|| {
        request
            .preset_config
            .as_ref()
            .map_or(DitherMode::Tpdf, |c| c.dither_mode)
    });

    if let Some(rate) = requested_rate_hz
        && rate == 0
    {
        return Err(TranscodeError::invalid_input(
            "targetSampleRateHz must be > 0",
        ));
    }

    // Fast-Path A: 1-bit DSD source directly to DSF or WavPack DSD without PCM conversion.
    if is_dsd_source
        && !has_active_user_nodes
        && !request.mastering.bake_active_dsp
        && requested_rate_hz.is_none()
        && requested_bit_depth.is_none()
    {
        if target_fmt == TranscodeTargetFormat::Dsf {
            if spec.channels == 0 || spec.channels > 6 {
                return Err(TranscodeError::invalid_input(format!(
                    "DSF output supports 1..=6 channels, got {}",
                    spec.channels
                )));
            }
            return Ok(PipelinePlan {
                is_dsd_source: true,
                fast_path_dsd: true,
                decimated_rate_hz: spec.sample_rate,
                target_rate_hz: spec.sample_rate,
                target_format: AudioSampleFormat::Dsd1,
                dither_mode: DitherMode::Off,
                dsd_pcm_gain_db: request.mastering.dsd_pcm_gain_db,
                backend: TargetBackend::PureRustDsf,
            });
        }
        if target_fmt == TranscodeTargetFormat::WavPack
            && (spec.channels == 1 || spec.channels == 2)
        {
            return Ok(PipelinePlan {
                is_dsd_source: true,
                fast_path_dsd: true,
                decimated_rate_hz: spec.sample_rate,
                target_rate_hz: spec.sample_rate,
                target_format: AudioSampleFormat::Dsd1,
                dither_mode: DitherMode::Off,
                dsd_pcm_gain_db: request.mastering.dsd_pcm_gain_db,
                backend: TargetBackend::PureRustWavPackDsd,
            });
        }
    }

    if target_fmt == TranscodeTargetFormat::Dsf {
        return Err(TranscodeError::invalid_input(
            "DSF preset does not support PCM sample rate, bit-depth, or DSP conversion",
        ));
    }

    let decimated_rate_hz = if is_dsd_source {
        choose_dsd_decimated_rate(spec.sample_rate, requested_rate_hz, target_fmt)?
    } else {
        spec.sample_rate
    };

    let base_rate = post_dsp_rate_hz.unwrap_or(if is_dsd_source {
        decimated_rate_hz
    } else {
        spec.sample_rate
    });

    let target_rate_hz = match target_fmt {
        TranscodeTargetFormat::Opus => {
            let candidate = requested_rate_hz.unwrap_or(base_rate);
            if matches!(candidate, 8_000 | 12_000 | 16_000 | 24_000 | 48_000) {
                candidate
            } else {
                48_000
            }
        }
        TranscodeTargetFormat::Mp3 => {
            if let Some(req) = requested_rate_hz {
                if req > 48_000 {
                    return Err(TranscodeError::invalid_input(
                        "MP3 does not support sample rates above 48000 Hz",
                    ));
                }
                req
            } else if base_rate > 48_000 {
                if base_rate.is_multiple_of(44_100) {
                    44_100
                } else {
                    48_000
                }
            } else {
                base_rate
            }
        }
        TranscodeTargetFormat::Aac => {
            if let Some(req) = requested_rate_hz {
                req
            } else if base_rate > 48_000 {
                if base_rate.is_multiple_of(44_100) {
                    44_100
                } else {
                    48_000
                }
            } else {
                base_rate
            }
        }
        _ => requested_rate_hz.unwrap_or(base_rate),
    };

    let mut target_format = match requested_bit_depth {
        Some(TranscodeTargetBitDepth::Int16) => AudioSampleFormat::S16,
        Some(TranscodeTargetBitDepth::Int24) => AudioSampleFormat::S24,
        Some(TranscodeTargetBitDepth::Float32) => AudioSampleFormat::F32,
        None => {
            if is_dsd_source {
                AudioSampleFormat::S24
            } else {
                spec.sample_format
            }
        }
    };

    if target_fmt == TranscodeTargetFormat::Flac {
        if requested_bit_depth == Some(TranscodeTargetBitDepth::Float32) {
            return Err(TranscodeError::invalid_input(
                "FLAC does not support 32-bit float output",
            ));
        }
        if matches!(
            target_format,
            AudioSampleFormat::F32 | AudioSampleFormat::F64
        ) {
            target_format = AudioSampleFormat::S24;
        }
    } else if target_fmt == TranscodeTargetFormat::Alac {
        if requested_bit_depth == Some(TranscodeTargetBitDepth::Float32) {
            return Err(TranscodeError::invalid_input(
                "ALAC does not support 32-bit float output",
            ));
        }
        if matches!(
            target_format,
            AudioSampleFormat::S32 | AudioSampleFormat::F32 | AudioSampleFormat::F64
        ) {
            target_format = AudioSampleFormat::S24;
        }
    }

    let flac_pref =
        request
            .preset_config
            .as_ref()
            .map_or(request.encoder_preferences.flac_encoder, |cfg| {
                match cfg.encoder {
                    TranscodeEncoderChoice::PureRust => FlacEncoderPreference::PureRustFlacenc,
                    TranscodeEncoderChoice::Ffmpeg => FlacEncoderPreference::Ffmpeg,
                    TranscodeEncoderChoice::Auto | TranscodeEncoderChoice::PlatformNative => {
                        FlacEncoderPreference::Auto
                    }
                }
            });
    let flac_compression = request
        .preset_config
        .as_ref()
        .map_or(8_u8, |cfg| cfg.compression_level.min(8));
    let pcm_pref = request.preset_config.as_ref().map_or(
        request.encoder_preferences.uncompressed_pcm_encoder,
        |cfg| match cfg.encoder {
            TranscodeEncoderChoice::Ffmpeg => PcmEncoderPreference::Ffmpeg,
            _ => PcmEncoderPreference::PureRustPcm,
        },
    );

    let backend = match target_fmt {
        TranscodeTargetFormat::Flac => {
            let can_flacenc = spec.channels <= 8
                && matches!(
                    target_format,
                    AudioSampleFormat::S16 | AudioSampleFormat::S24
                )
                && target_rate_hz <= 1_048_575;
            match flac_pref {
                FlacEncoderPreference::PureRustFlacenc => {
                    if !can_flacenc {
                        if target_format == AudioSampleFormat::S32 && requested_bit_depth.is_none()
                        {
                            target_format = AudioSampleFormat::S24;
                        } else {
                            return Err(TranscodeError::invalid_input(
                                "Pure-Rust flacenc supports <= 24-bit integer and <= 8 channels only",
                            ));
                        }
                    }
                    TargetBackend::PureRustFlac {
                        compression_level: flac_compression,
                    }
                }
                FlacEncoderPreference::Auto if can_flacenc => TargetBackend::PureRustFlac {
                    compression_level: flac_compression,
                },
                FlacEncoderPreference::Auto | FlacEncoderPreference::Ffmpeg => {
                    TargetBackend::FfmpegStdin {
                        args: vec![
                            "-c:a".to_owned(),
                            "flac".to_owned(),
                            "-compression_level".to_owned(),
                            flac_compression.to_string(),
                            "-threads".to_owned(),
                            "0".to_owned(),
                            "-f".to_owned(),
                            "flac".to_owned(),
                        ],
                    }
                }
            }
        }
        TranscodeTargetFormat::WavRf64 => match pcm_pref {
            PcmEncoderPreference::Auto | PcmEncoderPreference::PureRustPcm => {
                TargetBackend::PureRustWav
            }
            PcmEncoderPreference::Ffmpeg => {
                let ffmpeg = resolve_ffmpeg_for_encode(request)?;
                verify_ffmpeg_target(&ffmpeg, None, "wav")?;
                TargetBackend::FfmpegStdin {
                    args: vec![
                        "-c:a".to_owned(),
                        pcm_le_codec_for(target_format).to_owned(),
                        "-rf64".to_owned(),
                        "auto".to_owned(),
                        "-f".to_owned(),
                        "wav".to_owned(),
                    ],
                }
            }
        },
        TranscodeTargetFormat::Aiff => match pcm_pref {
            PcmEncoderPreference::Auto | PcmEncoderPreference::PureRustPcm => {
                TargetBackend::PureRustAiff
            }
            PcmEncoderPreference::Ffmpeg => {
                let ffmpeg = resolve_ffmpeg_for_encode(request)?;
                verify_ffmpeg_target(&ffmpeg, None, "aiff")?;
                TargetBackend::FfmpegStdin {
                    args: vec![
                        "-c:a".to_owned(),
                        pcm_be_codec_for(target_format).to_owned(),
                        "-f".to_owned(),
                        "aiff".to_owned(),
                    ],
                }
            }
        },
        TranscodeTargetFormat::Wave64 => match pcm_pref {
            PcmEncoderPreference::Auto | PcmEncoderPreference::PureRustPcm => {
                TargetBackend::PureRustW64
            }
            PcmEncoderPreference::Ffmpeg => {
                let ffmpeg = resolve_ffmpeg_for_encode(request)?;
                verify_ffmpeg_target(&ffmpeg, None, "w64")?;
                TargetBackend::FfmpegStdin {
                    args: vec![
                        "-c:a".to_owned(),
                        pcm_le_codec_for(target_format).to_owned(),
                        "-f".to_owned(),
                        "w64".to_owned(),
                    ],
                }
            }
        },
        TranscodeTargetFormat::WavPack => {
            let ffmpeg = resolve_ffmpeg_for_encode(request)?;
            verify_ffmpeg_target(&ffmpeg, Some("wavpack"), "wv")?;
            TargetBackend::FfmpegStdin {
                args: vec![
                    "-c:a".to_owned(),
                    "wavpack".to_owned(),
                    "-f".to_owned(),
                    "wv".to_owned(),
                ],
            }
        }
        TranscodeTargetFormat::Aac => {
            let ffmpeg = resolve_ffmpeg_for_encode(request)?;
            let args = if let Some(cfg) = &request.preset_config {
                build_aac_args_for_preset(
                    &ffmpeg,
                    cfg,
                    request.encoder_preferences.aac_encoder,
                    target_rate_hz,
                )
            } else {
                let encoder = select_aac_encoder(
                    &ffmpeg,
                    request.encoder_preferences.aac_encoder,
                    target_rate_hz,
                );
                vec![
                    "-c:a".to_owned(),
                    encoder,
                    "-b:a".to_owned(),
                    "256k".to_owned(),
                    "-movflags".to_owned(),
                    "+faststart".to_owned(),
                    "-f".to_owned(),
                    "mp4".to_owned(),
                ]
            };
            TargetBackend::FfmpegStdin { args }
        }
        TranscodeTargetFormat::Alac => TargetBackend::FfmpegStdin {
            args: vec![
                "-c:a".to_owned(),
                "alac".to_owned(),
                "-movflags".to_owned(),
                "+faststart".to_owned(),
                "-f".to_owned(),
                "ipod".to_owned(),
            ],
        },
        TranscodeTargetFormat::Opus => {
            let args = if let Some(cfg) = &request.preset_config {
                build_opus_args_for_preset(cfg)
            } else {
                vec![
                    "-c:a".to_owned(),
                    "libopus".to_owned(),
                    "-b:a".to_owned(),
                    "160k".to_owned(),
                    "-vbr".to_owned(),
                    "on".to_owned(),
                    "-compression_level".to_owned(),
                    "10".to_owned(),
                    "-application".to_owned(),
                    "audio".to_owned(),
                    "-f".to_owned(),
                    "opus".to_owned(),
                ]
            };
            TargetBackend::FfmpegStdin { args }
        }
        TranscodeTargetFormat::Mp3 => {
            let args = if let Some(cfg) = &request.preset_config {
                build_mp3_args_for_preset(cfg)
            } else if request.preset_id == TranscodePresetId::Mp3Vbr0 {
                vec![
                    "-c:a".to_owned(),
                    "libmp3lame".to_owned(),
                    "-q:a".to_owned(),
                    "0".to_owned(),
                    "-compression_level".to_owned(),
                    "2".to_owned(),
                    "-write_xing".to_owned(),
                    "1".to_owned(),
                    "-f".to_owned(),
                    "mp3".to_owned(),
                ]
            } else {
                vec![
                    "-c:a".to_owned(),
                    "libmp3lame".to_owned(),
                    "-b:a".to_owned(),
                    "320k".to_owned(),
                    "-compression_level".to_owned(),
                    "2".to_owned(),
                    "-write_xing".to_owned(),
                    "1".to_owned(),
                    "-f".to_owned(),
                    "mp3".to_owned(),
                ]
            };
            TargetBackend::FfmpegStdin { args }
        }
        TranscodeTargetFormat::Dsf => {
            return Err(TranscodeError::invalid_input(
                "DSF preset requires 1-bit DSD fast-path without PCM conversion",
            ));
        }
    };

    Ok(PipelinePlan {
        is_dsd_source,
        fast_path_dsd: false,
        decimated_rate_hz,
        target_rate_hz,
        target_format,
        dither_mode: effective_dither,
        dsd_pcm_gain_db: request.mastering.dsd_pcm_gain_db,
        backend,
    })
}

fn pcm_le_codec_for(format: AudioSampleFormat) -> &'static str {
    match format {
        AudioSampleFormat::S16 => "pcm_s16le",
        AudioSampleFormat::S24 => "pcm_s24le",
        AudioSampleFormat::S32 => "pcm_s32le",
        AudioSampleFormat::F32 => "pcm_f32le",
        AudioSampleFormat::F64 => "pcm_f64le",
        AudioSampleFormat::Dsd1 => "pcm_s24le",
    }
}

fn pcm_be_codec_for(format: AudioSampleFormat) -> &'static str {
    match format {
        AudioSampleFormat::S16 => "pcm_s16be",
        AudioSampleFormat::S24 => "pcm_s24be",
        AudioSampleFormat::S32 => "pcm_s32be",
        AudioSampleFormat::F32 => "pcm_f32be",
        AudioSampleFormat::F64 => "pcm_f64be",
        AudioSampleFormat::Dsd1 => "pcm_s24be",
    }
}

fn streaming_wav_header(channels: u16, sample_rate: u32, format: AudioSampleFormat) -> Vec<u8> {
    let (bits_per_sample, is_float): (u16, bool) = match format {
        AudioSampleFormat::S16 => (16, false),
        AudioSampleFormat::S24 => (24, false),
        AudioSampleFormat::S32 => (32, false),
        AudioSampleFormat::F32 => (32, true),
        AudioSampleFormat::F64 => (64, true),
        AudioSampleFormat::Dsd1 => (24, false),
    };
    let block_align = channels.saturating_mul(bits_per_sample / 8);
    let byte_rate = sample_rate.saturating_mul(u32::from(block_align));
    let use_extensible = channels > 2 || bits_per_sample > 16 || is_float;

    let mut hdr = Vec::with_capacity(80);
    hdr.extend_from_slice(b"RIFF");
    hdr.extend_from_slice(&u32::MAX.to_le_bytes());
    hdr.extend_from_slice(b"WAVE");
    hdr.extend_from_slice(b"fmt ");
    if !use_extensible {
        hdr.extend_from_slice(&16_u32.to_le_bytes());
        hdr.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        hdr.extend_from_slice(&channels.to_le_bytes());
        hdr.extend_from_slice(&sample_rate.to_le_bytes());
        hdr.extend_from_slice(&byte_rate.to_le_bytes());
        hdr.extend_from_slice(&block_align.to_le_bytes());
        hdr.extend_from_slice(&bits_per_sample.to_le_bytes());
    } else {
        const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38,
            0x9B, 0x71,
        ];
        const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
            0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38,
            0x9B, 0x71,
        ];
        let channel_mask: u32 = match channels {
            1 => 0x0000_0004,
            2 => 0x0000_0003,
            6 => 0x0000_003F,
            8 => 0x0000_063F,
            _ => 0,
        };
        hdr.extend_from_slice(&40_u32.to_le_bytes());
        hdr.extend_from_slice(&0xFFFE_u16.to_le_bytes());
        hdr.extend_from_slice(&channels.to_le_bytes());
        hdr.extend_from_slice(&sample_rate.to_le_bytes());
        hdr.extend_from_slice(&byte_rate.to_le_bytes());
        hdr.extend_from_slice(&block_align.to_le_bytes());
        hdr.extend_from_slice(&bits_per_sample.to_le_bytes());
        hdr.extend_from_slice(&22_u16.to_le_bytes());
        hdr.extend_from_slice(&bits_per_sample.to_le_bytes());
        hdr.extend_from_slice(&channel_mask.to_le_bytes());
        hdr.extend_from_slice(if is_float {
            &KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            &KSDATAFORMAT_SUBTYPE_PCM
        });
    }
    hdr.extend_from_slice(b"data");
    hdr.extend_from_slice(&u32::MAX.to_le_bytes());
    hdr
}

pub(super) struct PreparedPipeline {
    decoder: Box<dyn AudioDecoder>,
    spec: AudioStreamSpec,
    plan: PipelinePlan,
    dsp_chain: Option<OfflineDspChain>,
}

fn find_tag_case_insensitive<'a>(
    tags: &'a BTreeMap<String, Vec<String>>,
    target: &str,
) -> Option<&'a Vec<String>> {
    tags.get(target).or_else(|| {
        tags.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(target))
            .map(|(_, v)| v)
    })
}

fn has_cd_preemphasis_tag(tags: Option<&BTreeMap<String, Vec<String>>>) -> bool {
    let Some(tags) = tags else {
        return false;
    };
    [
        "PRE_EMPHASIS",
        "PREEMPHASIS",
        "CD_PREEMPHASIS",
        "ITUNES_PREEMPHASIS",
    ]
    .into_iter()
    .any(|key| {
        find_tag_case_insensitive(tags, key).is_some_and(|values| {
            values.iter().any(|raw| {
                matches!(
                    raw.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
        })
    })
}

fn measure_source_integrated_lufs(
    source_abs: &Path,
    request: &TranscodeFileRequest,
    target_fmt: TranscodeTargetFormat,
) -> Option<f32> {
    let mut decoder = open_source_decoder(source_abs, request).ok()?;
    let spec = decoder.spec().clone();
    let ch = usize::from(spec.channels.max(1));
    let mut decimator = if spec.sample_format.is_dsd() {
        let pcm_rate = choose_dsd_decimated_rate(spec.sample_rate, None, target_fmt).ok()?;
        Some(DsdFirDecimator::new(spec.channels, spec.sample_rate, pcm_rate, 6).ok()?)
    } else {
        None
    };
    let analysis_rate = decimator
        .as_ref()
        .map_or(spec.sample_rate, DsdFirDecimator::target_sample_rate);
    let mut analyzer = LoudnessAnalyzer::new(analysis_rate, spec.channels).ok()?;
    let mut buf = SampleBuffer::with_format(spec.sample_format);
    let mut f64_scratch = Vec::new();
    while decoder.read_chunk(&mut buf).ok()? > 0 {
        check_cancelled(request.cancel.as_ref()).ok()?;
        if let Some(dec) = &mut decimator {
            if let SampleBuffer::Dsd(bytes) = &buf {
                let byte_frames = bytes.len() / ch;
                f64_scratch.resize((byte_frames + 8) * ch, 0.0);
                let out_frames = dec.process_dsd_bytes(bytes, &mut f64_scratch);
                if out_frames > 0 {
                    analyzer.process_f64(&f64_scratch[..out_frames * ch]);
                }
            }
        } else {
            let slice = match &buf {
                SampleBuffer::S16(s) => SampleSlice::S16(s),
                SampleBuffer::S24(s) => SampleSlice::S24(s),
                SampleBuffer::S32(s) => SampleSlice::S32(s),
                SampleBuffer::F32(s) => SampleSlice::F32(s),
                SampleBuffer::F64(s) => SampleSlice::F64(s),
                SampleBuffer::Dsd(_) => continue,
            };
            f64_scratch.resize(slice.len(), 0.0);
            let n = samples_to_f64(slice, &mut f64_scratch);
            analyzer.process_f64(&f64_scratch[..n]);
        }
    }
    analyzer.finish().integrated_lufs
}

fn load_convolver_ir_data(
    ir_path: &Path,
    request: &TranscodeFileRequest,
) -> Result<ConvolverIrData, TranscodeError> {
    check_cancelled(request.cancel.as_ref())?;
    let ffmpeg_path = request
        .ffmpeg_path
        .clone()
        .or_else(|| resolve_ffmpeg_binary().ok());
    let ffprobe_path = resolve_ffprobe_binary().ok();
    let codec_opts = CodecOpenOptions {
        preferences: request.decoder_preferences,
        known_spec: None,
        ffmpeg_path,
        ffprobe_path,
        cancel: None,
    };
    let mut opened = DecoderRegistry::open(&LogicalTrackSource::from_path(ir_path), &codec_opts)
        .map_err(map_codec_err)?;
    let ir_spec = opened.decoder.spec().clone();
    if ir_spec.sample_format.is_dsd() {
        return Err(TranscodeError::invalid_input(
            "Convolver impulse response must be PCM, not 1-bit DSD",
        ));
    }
    let mut ir_f64 = Vec::new();
    let mut chunk_f64 = Vec::new();
    let mut buf = SampleBuffer::with_format(ir_spec.sample_format);
    let mut frames_read = 0_usize;

    loop {
        check_cancelled(request.cancel.as_ref())?;
        let frames = opened.decoder.read_chunk(&mut buf).map_err(map_codec_err)?;
        if frames == 0 {
            break;
        }
        frames_read = frames_read.saturating_add(frames);
        if frames_read > MAX_CONVOLVER_IR_FRAMES {
            return Err(TranscodeError::invalid_input(format!(
                "Impulse response exceeds maximum {MAX_CONVOLVER_IR_FRAMES} frames"
            )));
        }
        let slice = match &buf {
            SampleBuffer::S16(s) => SampleSlice::S16(s),
            SampleBuffer::S24(s) => SampleSlice::S24(s),
            SampleBuffer::S32(s) => SampleSlice::S32(s),
            SampleBuffer::F32(s) => SampleSlice::F32(s),
            SampleBuffer::F64(s) => SampleSlice::F64(s),
            SampleBuffer::Dsd(_) => {
                return Err(TranscodeError::invalid_input(
                    "Convolver impulse response must be PCM",
                ));
            }
        };
        chunk_f64.resize(slice.len(), 0.0);
        let written = samples_to_f64(slice, &mut chunk_f64);
        ir_f64.extend_from_slice(&chunk_f64[..written]);
    }

    if ir_f64.is_empty() {
        return Err(TranscodeError::invalid_input(
            "Convolver impulse response contains zero audio frames",
        ));
    }

    Ok(ConvolverIrData {
        samples: ir_f64.into(),
        channels: ir_spec.channels,
        sample_rate: ir_spec.sample_rate,
    })
}

fn build_offline_dsp_chain(
    source_abs: &Path,
    spec: &AudioStreamSpec,
    decimated_rate_hz: u32,
    target_fmt: TranscodeTargetFormat,
    request: &TranscodeFileRequest,
    resolved_nodes: &[DspChainNode],
    dsp_tags: Option<&BTreeMap<String, Vec<String>>>,
) -> Result<Option<OfflineDspChain>, TranscodeError> {
    if !should_bake_active_dsp(request) {
        return Ok(None);
    }

    let processing_rate = if spec.sample_format.is_dsd() {
        decimated_rate_hz
    } else {
        spec.sample_rate
    };

    let mut convolver_irs = BTreeMap::new();
    for node in resolved_nodes.iter().filter(|n| n.enabled) {
        if let DspProcessorConfig::FirConvolver(cfg) = &node.processor
            && cfg.enabled
            && let Some(raw_path) = cfg
                .ir_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            && !convolver_irs.contains_key(raw_path)
        {
            // Load readable PCM IRs; unreadable paths gracefully omit the entry so
            // `DspNodeChain` passes through cleanly per spec.
            if Path::new(raw_path).is_file() {
                let ir_data = load_convolver_ir_data(Path::new(raw_path), request)?;
                convolver_irs.insert(raw_path.to_owned(), ir_data);
            }
        }
    }

    let empty_tags = BTreeMap::new();
    let tag_ref = dsp_tags.unwrap_or(&empty_tags);
    let mut loudness_ctx = TrackLoudnessContext::from_tags_and_metrics(
        tag_ref,
        request.integrated_lufs.map(f64::from),
        None,
    );
    let has_preemph = has_cd_preemphasis_tag(dsp_tags);

    let needs_ebur128_measurement = resolved_nodes.iter().filter(|n| n.enabled).any(|node| {
        matches!(
            &node.processor,
            DspProcessorConfig::Loudness(cfg)
                if matches!(cfg.mode, LoudnessNormMode::EbuR128Target { .. })
        )
    });
    if needs_ebur128_measurement
        && loudness_ctx.integrated_lufs.is_none()
        && loudness_ctx.track_gain_db.is_none()
        && loudness_ctx.album_gain_db.is_none()
        && let Some(measured_lufs) = measure_source_integrated_lufs(source_abs, request, target_fmt)
    {
        loudness_ctx.integrated_lufs = Some(f64::from(measured_lufs));
    }

    let chain = OfflineDspChain::new(
        resolved_nodes,
        processing_rate,
        spec.channels,
        request.decoder_preferences,
        has_preemph,
        loudness_ctx,
        &convolver_irs,
    )
    .map_err(|err| TranscodeError::invalid_input(err.to_string()))?;
    Ok(Some(chain))
}

pub(super) fn prepare_transcode_pipeline(
    source_abs: &Path,
    request: &TranscodeFileRequest,
    dsp_tags: Option<&BTreeMap<String, Vec<String>>>,
) -> Result<PreparedPipeline, TranscodeError> {
    let resolved_nodes = resolve_request_dsp_nodes(request)?;
    let decoder = open_source_decoder(source_abs, request)?;
    let spec = decoder.spec().clone();
    let target_fmt = request.preset_config.as_ref().map_or_else(
        || preset_id_to_target_format(request.preset_id),
        |c| c.format,
    );

    // First build preliminary plan without DSP rate shift to validate target format and DSD fast-path.
    let prelim_plan = build_pipeline_plan(&spec, request, &resolved_nodes, None)?;
    if prelim_plan.fast_path_dsd {
        return Ok(PreparedPipeline {
            decoder,
            spec,
            plan: prelim_plan,
            dsp_chain: None,
        });
    }

    let dsp_chain = build_offline_dsp_chain(
        source_abs,
        &spec,
        prelim_plan.decimated_rate_hz,
        target_fmt,
        request,
        &resolved_nodes,
        dsp_tags,
    )?;
    let plan = if let Some(chain) = &dsp_chain {
        build_pipeline_plan(
            &spec,
            request,
            &resolved_nodes,
            Some(chain.output_sample_rate()),
        )?
    } else {
        prelim_plan
    };

    Ok(PreparedPipeline {
        decoder,
        spec,
        plan,
        dsp_chain,
    })
}

pub(super) async fn execute_prepared_pipeline(
    prepared: PreparedPipeline,
    request: &TranscodeFileRequest,
    staged: TemporaryOutput,
) -> Result<TemporaryOutput, TranscodeError> {
    let PreparedPipeline {
        mut decoder,
        spec,
        plan,
        dsp_chain,
    } = prepared;

    if plan.fast_path_dsd {
        let cancel = request.cancel.clone();
        let backend = plan.backend.clone();
        return tokio::task::spawn_blocking(move || {
            run_fast_dsd_path(decoder.as_mut(), &spec, &backend, cancel.as_ref(), staged)
        })
        .await
        .map_err(|err| TranscodeError::failed(format!("DSD encode worker failed: {err}")))?;
    }

    match &plan.backend {
        TargetBackend::PureRustFlac { compression_level } => {
            let compression = *compression_level;
            let cancel = request.cancel.clone();
            let target_spec = AudioStreamSpec {
                sample_rate: plan.target_rate_hz,
                channels: spec.channels,
                sample_format: plan.target_format,
                bits_per_sample: Some(plan.target_format.bits()),
            };
            tokio::task::spawn_blocking(move || {
                let encoder = open_flac_encoder(&staged.0, target_spec, compression)
                    .map_err(map_codec_err)?;
                run_pcm_path_to_encoder(
                    decoder.as_mut(),
                    &spec,
                    &plan,
                    dsp_chain,
                    encoder,
                    cancel.as_ref(),
                    staged,
                )
            })
            .await
            .map_err(|err| TranscodeError::failed(format!("FLAC encode worker failed: {err}")))?
        }
        TargetBackend::PureRustWav | TargetBackend::PureRustAiff | TargetBackend::PureRustW64 => {
            let cancel = request.cancel.clone();
            let target_spec = AudioStreamSpec {
                sample_rate: plan.target_rate_hz,
                channels: spec.channels,
                sample_format: plan.target_format,
                bits_per_sample: Some(plan.target_format.bits()),
            };
            let backend = plan.backend.clone();
            tokio::task::spawn_blocking(move || {
                let encoder = match backend {
                    TargetBackend::PureRustWav => open_wav_rf64_encoder(&staged.0, target_spec),
                    TargetBackend::PureRustAiff => open_aiff_encoder(&staged.0, target_spec),
                    TargetBackend::PureRustW64 => open_w64_encoder(&staged.0, target_spec),
                    _ => {
                        return Err(TranscodeError::failed(
                            "Unexpected PCM backend variant in worker",
                        ));
                    }
                }
                .map_err(map_codec_err)?;
                run_pcm_path_to_encoder(
                    decoder.as_mut(),
                    &spec,
                    &plan,
                    dsp_chain,
                    encoder,
                    cancel.as_ref(),
                    staged,
                )
            })
            .await
            .map_err(|err| TranscodeError::failed(format!("PCM encode worker failed: {err}")))?
        }
        TargetBackend::FfmpegStdin { args } => {
            let ffmpeg = resolve_ffmpeg_for_encode(request)?;
            let mut full_args = vec![
                "-hide_banner".to_owned(),
                "-nostdin".to_owned(),
                "-v".to_owned(),
                "error".to_owned(),
                "-y".to_owned(),
                "-f".to_owned(),
                "wav".to_owned(),
                "-i".to_owned(),
                "pipe:0".to_owned(),
            ];
            full_args.extend(args.iter().cloned());
            full_args.push(path_to_string(&staged.0));
            run_ffmpeg_piped(
                &ffmpeg,
                &full_args,
                decoder,
                spec,
                plan,
                dsp_chain,
                request.cancel.clone(),
                staged,
            )
            .await
        }
        TargetBackend::PureRustDsf | TargetBackend::PureRustWavPackDsd => Err(
            TranscodeError::failed("fast_path_dsd always handles pure-Rust DSD encoders"),
        ),
    }
}

fn run_fast_dsd_path(
    decoder: &mut dyn AudioDecoder,
    spec: &AudioStreamSpec,
    backend: &TargetBackend,
    cancel: Option<&Arc<AtomicBool>>,
    staged: TemporaryOutput,
) -> Result<TemporaryOutput, TranscodeError> {
    let mut encoder = match backend {
        TargetBackend::PureRustDsf => {
            open_dsf_encoder(&staged.0, spec.clone()).map_err(map_codec_err)?
        }
        TargetBackend::PureRustWavPackDsd => {
            open_wavpack_dsd_encoder(&staged.0, spec.clone()).map_err(map_codec_err)?
        }
        _ => {
            return Err(TranscodeError::failed(
                "Unexpected non-DSD backend in fast DSD path",
            ));
        }
    };

    let mut buf = SampleBuffer::with_format(AudioSampleFormat::Dsd1);
    loop {
        check_cancelled(cancel)?;
        let frames = decoder.read_chunk(&mut buf).map_err(map_codec_err)?;
        if frames == 0 {
            break;
        }
        encoder.write_block(&buf).map_err(map_codec_err)?;
    }
    check_cancelled(cancel)?;
    encoder.finalize().map_err(map_codec_err)?;
    Ok(staged)
}

struct PcmTransformPipeline {
    channels: usize,
    target_format: AudioSampleFormat,
    decimator: Option<DsdFirDecimator>,
    dsp_chain: Option<OfflineDspChain>,
    resampler: rv_dsp::MasteringResampler,
    dither: DitherQuantizer,
    bit_perfect_bypass: bool,
    pcm_f64: Vec<f64>,
    dsp_f64: Vec<f64>,
    resampled_f64: Vec<f64>,
    out_i16: Vec<i16>,
    out_i32: Vec<i32>,
    out_f32: Vec<f32>,
}

impl PcmTransformPipeline {
    fn new(
        spec: &AudioStreamSpec,
        plan: &PipelinePlan,
        dsp_chain: Option<OfflineDspChain>,
    ) -> Result<Self, TranscodeError> {
        let channels = usize::from(spec.channels.max(1));
        let decimator = if plan.is_dsd_source {
            Some(
                DsdFirDecimator::new(
                    spec.channels,
                    spec.sample_rate,
                    plan.decimated_rate_hz,
                    plan.dsd_pcm_gain_db,
                )
                .map_err(|err| TranscodeError::failed(err.to_string()))?,
            )
        } else {
            None
        };
        let in_rate = if let Some(chain) = &dsp_chain {
            chain.output_sample_rate()
        } else if plan.is_dsd_source {
            plan.decimated_rate_hz
        } else {
            spec.sample_rate
        };
        let resampler = rv_dsp::MasteringResampler::new(
            in_rate,
            plan.target_rate_hz,
            spec.channels,
            rv_core::ResamplerPhaseMode::LinearPhase,
            2048,
        )
        .map_err(|err| TranscodeError::failed(err.to_string()))?;
        let dither = DitherQuantizer::new(
            plan.dither_mode,
            plan.target_rate_hz,
            channels,
            0x5245_454C_564F_5801,
        );
        let bit_perfect_bypass = dsp_chain.is_none()
            && !plan.is_dsd_source
            && resampler.is_bypass()
            && spec.sample_format == plan.target_format;
        Ok(Self {
            channels,
            target_format: plan.target_format,
            decimator,
            dsp_chain,
            resampler,
            dither,
            bit_perfect_bypass,
            pcm_f64: Vec::new(),
            dsp_f64: Vec::new(),
            resampled_f64: Vec::new(),
            out_i16: Vec::new(),
            out_i32: Vec::new(),
            out_f32: Vec::new(),
        })
    }

    fn process_decoded<'a>(
        &'a mut self,
        decoded: &'a SampleBuffer,
        is_eof: bool,
        scratch_buf: &'a mut SampleBuffer,
    ) -> Result<Option<&'a SampleBuffer>, TranscodeError> {
        if self.bit_perfect_bypass {
            if is_eof || decoded.is_empty() {
                return Ok(None);
            }
            return Ok(Some(decoded));
        }

        let ch = self.channels;
        if is_eof {
            if let Some(chain) = &mut self.dsp_chain {
                self.dsp_f64.clear();
                chain
                    .flush(&mut self.dsp_f64)
                    .map_err(|err| TranscodeError::failed(err.to_string()))?;
                self.resampler
                    .process_interleaved(&self.dsp_f64, true, &mut self.resampled_f64)
                    .map_err(|err| TranscodeError::failed(err.to_string()))?;
            } else {
                self.resampler
                    .process_interleaved(&[], true, &mut self.resampled_f64)
                    .map_err(|err| TranscodeError::failed(err.to_string()))?;
            }
        } else if let Some(decimator) = &mut self.decimator {
            let SampleBuffer::Dsd(dsd_bytes) = decoded else {
                return Err(TranscodeError::failed("Expected Dsd SampleBuffer"));
            };
            let byte_frames = dsd_bytes.len() / ch;
            if byte_frames == 0 {
                return Ok(None);
            }
            self.pcm_f64.resize((byte_frames + 1) * ch, 0.0);
            let out_frames = decimator.process_dsd_bytes(dsd_bytes, &mut self.pcm_f64);
            let post_dsp = if let Some(chain) = &mut self.dsp_chain {
                self.dsp_f64.clear();
                chain
                    .process_f64(&self.pcm_f64[..out_frames * ch], &mut self.dsp_f64)
                    .map_err(|err| TranscodeError::failed(err.to_string()))?;
                self.dsp_f64.as_slice()
            } else {
                &self.pcm_f64[..out_frames * ch]
            };
            self.resampler
                .process_interleaved(post_dsp, false, &mut self.resampled_f64)
                .map_err(|err| TranscodeError::failed(err.to_string()))?;
        } else if let Some(chain) = &mut self.dsp_chain {
            self.dsp_f64.clear();
            match decoded {
                SampleBuffer::S16(s) => {
                    if s.is_empty() {
                        return Ok(None);
                    }
                    chain
                        .process_s16(s, &mut self.dsp_f64)
                        .map_err(|err| TranscodeError::failed(err.to_string()))?;
                }
                SampleBuffer::S24(s) => {
                    if s.is_empty() {
                        return Ok(None);
                    }
                    self.pcm_f64.resize(s.len(), 0.0);
                    let n = samples_to_f64(SampleSlice::S24(s), &mut self.pcm_f64);
                    chain
                        .process_f64(&self.pcm_f64[..n], &mut self.dsp_f64)
                        .map_err(|err| TranscodeError::failed(err.to_string()))?;
                }
                SampleBuffer::S32(s) => {
                    if s.is_empty() {
                        return Ok(None);
                    }
                    self.pcm_f64.resize(s.len(), 0.0);
                    let n = samples_to_f64(SampleSlice::S32(s), &mut self.pcm_f64);
                    chain
                        .process_f64(&self.pcm_f64[..n], &mut self.dsp_f64)
                        .map_err(|err| TranscodeError::failed(err.to_string()))?;
                }
                SampleBuffer::F32(s) => {
                    if s.is_empty() {
                        return Ok(None);
                    }
                    self.pcm_f64.resize(s.len(), 0.0);
                    let n = samples_to_f64(SampleSlice::F32(s), &mut self.pcm_f64);
                    chain
                        .process_f64(&self.pcm_f64[..n], &mut self.dsp_f64)
                        .map_err(|err| TranscodeError::failed(err.to_string()))?;
                }
                SampleBuffer::F64(s) => {
                    if s.is_empty() {
                        return Ok(None);
                    }
                    self.pcm_f64.resize(s.len(), 0.0);
                    let n = samples_to_f64(SampleSlice::F64(s), &mut self.pcm_f64);
                    chain
                        .process_f64(&self.pcm_f64[..n], &mut self.dsp_f64)
                        .map_err(|err| TranscodeError::failed(err.to_string()))?;
                }
                SampleBuffer::Dsd(_) => {
                    return Err(TranscodeError::failed("Unexpected Dsd SampleBuffer"));
                }
            }
            self.resampler
                .process_interleaved(&self.dsp_f64, false, &mut self.resampled_f64)
                .map_err(|err| TranscodeError::failed(err.to_string()))?;
        } else {
            let slice = match decoded {
                SampleBuffer::S16(s) => SampleSlice::S16(s),
                SampleBuffer::S24(s) => SampleSlice::S24(s),
                SampleBuffer::S32(s) => SampleSlice::S32(s),
                SampleBuffer::F32(s) => SampleSlice::F32(s),
                SampleBuffer::F64(s) => SampleSlice::F64(s),
                SampleBuffer::Dsd(_) => {
                    return Err(TranscodeError::failed("Unexpected Dsd SampleBuffer"));
                }
            };
            if slice.is_empty() {
                return Ok(None);
            }
            self.pcm_f64.resize(slice.len(), 0.0);
            let n = samples_to_f64(slice, &mut self.pcm_f64);
            self.resampler
                .process_interleaved(&self.pcm_f64[..n], false, &mut self.resampled_f64)
                .map_err(|err| TranscodeError::failed(err.to_string()))?;
        }

        if self.resampled_f64.is_empty() {
            return Ok(None);
        }

        let len = self.resampled_f64.len();
        match self.target_format {
            AudioSampleFormat::S16 => {
                self.out_i16.resize(len, 0);
                self.dither
                    .quantize_to_i16(&self.resampled_f64, &mut self.out_i16);
                *scratch_buf = SampleBuffer::S16(std::mem::take(&mut self.out_i16));
            }
            AudioSampleFormat::S24 => {
                self.out_i32.resize(len, 0);
                self.dither
                    .quantize_to_i24_i32(&self.resampled_f64, &mut self.out_i32);
                *scratch_buf = SampleBuffer::S24(std::mem::take(&mut self.out_i32));
            }
            AudioSampleFormat::S32 => {
                self.out_i32.resize(len, 0);
                self.dither
                    .quantize_to_i32(&self.resampled_f64, &mut self.out_i32);
                *scratch_buf = SampleBuffer::S32(std::mem::take(&mut self.out_i32));
            }
            AudioSampleFormat::F32 => {
                self.out_f32.resize(len, 0.0);
                DitherQuantizer::convert_to_f32(&self.resampled_f64, &mut self.out_f32);
                *scratch_buf = SampleBuffer::F32(std::mem::take(&mut self.out_f32));
            }
            AudioSampleFormat::F64 => {
                *scratch_buf = SampleBuffer::F64(self.resampled_f64.clone());
            }
            AudioSampleFormat::Dsd1 => {
                return Err(TranscodeError::failed("Unexpected Dsd1 target in PCM path"));
            }
        }
        Ok(Some(scratch_buf))
    }

    fn reclaim_scratch(&mut self, scratch_buf: &mut SampleBuffer) {
        if self.bit_perfect_bypass {
            return;
        }
        match std::mem::replace(scratch_buf, SampleBuffer::S16(Vec::new())) {
            SampleBuffer::S16(mut v) => {
                v.clear();
                self.out_i16 = v;
            }
            SampleBuffer::S24(mut v) | SampleBuffer::S32(mut v) => {
                v.clear();
                self.out_i32 = v;
            }
            SampleBuffer::F32(mut v) => {
                v.clear();
                self.out_f32 = v;
            }
            _ => {}
        }
    }
}

fn run_pcm_path_to_encoder(
    decoder: &mut dyn AudioDecoder,
    spec: &AudioStreamSpec,
    plan: &PipelinePlan,
    dsp_chain: Option<OfflineDspChain>,
    mut encoder: Box<dyn AudioStreamEncoder>,
    cancel: Option<&Arc<AtomicBool>>,
    staged: TemporaryOutput,
) -> Result<TemporaryOutput, TranscodeError> {
    let mut pipeline = PcmTransformPipeline::new(spec, plan, dsp_chain)?;
    let mut read_buf = SampleBuffer::with_format(spec.sample_format);
    let mut scratch_buf = SampleBuffer::with_format(plan.target_format);

    loop {
        check_cancelled(cancel)?;
        let frames = decoder.read_chunk(&mut read_buf).map_err(map_codec_err)?;
        let is_eof = frames == 0;
        if let Some(block) = pipeline.process_decoded(&read_buf, is_eof, &mut scratch_buf)? {
            encoder.write_block(block).map_err(map_codec_err)?;
            pipeline.reclaim_scratch(&mut scratch_buf);
        }
        if is_eof {
            break;
        }
    }
    check_cancelled(cancel)?;
    encoder.finalize().map_err(map_codec_err)?;
    Ok(staged)
}

fn pack_pcm_le_bytes(block: &SampleBuffer, out: &mut Vec<u8>) {
    out.clear();
    match block {
        SampleBuffer::S16(samples) => {
            out.reserve(samples.len() * 2);
            for &s in samples {
                out.extend_from_slice(&s.to_le_bytes());
            }
        }
        SampleBuffer::S24(samples) => {
            out.reserve(samples.len() * 3);
            for &s in samples {
                let le = s.clamp(-8_388_608, 8_388_607).to_le_bytes();
                out.extend_from_slice(&le[..3]);
            }
        }
        SampleBuffer::S32(samples) => {
            out.reserve(samples.len() * 4);
            for &s in samples {
                out.extend_from_slice(&s.to_le_bytes());
            }
        }
        SampleBuffer::F32(samples) => {
            out.reserve(samples.len() * 4);
            for &s in samples {
                out.extend_from_slice(&s.to_le_bytes());
            }
        }
        SampleBuffer::F64(samples) => {
            out.reserve(samples.len() * 8);
            for &s in samples {
                out.extend_from_slice(&s.to_le_bytes());
            }
        }
        SampleBuffer::Dsd(_) => {}
    }
}

async fn run_ffmpeg_piped(
    ffmpeg: &Path,
    args: &[String],
    mut decoder: Box<dyn AudioDecoder>,
    spec: AudioStreamSpec,
    plan: PipelinePlan,
    dsp_chain: Option<OfflineDspChain>,
    cancel: Option<Arc<AtomicBool>>,
    staged: TemporaryOutput,
) -> Result<TemporaryOutput, TranscodeError> {
    check_cancelled(cancel.as_ref())?;
    let child = Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| TranscodeError::io(format!("Failed to spawn ffmpeg: {error}")))?;
    let mut guard = ReapGuard::new(child, staged);
    let Some(mut stdin) = guard.child().and_then(|c| c.stdin.take()) else {
        let _ = guard.reap().await;
        return Err(TranscodeError::io("ffmpeg missing piped stdin"));
    };
    let Some(mut stderr) = guard.child().and_then(|c| c.stderr.take()) else {
        drop(stdin);
        let _ = guard.reap().await;
        return Err(TranscodeError::io("ffmpeg missing piped stderr"));
    };

    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(PIPE_CHANNEL_CAPACITY);
    let producer_cancel = cancel.clone();
    let producer = tokio::task::spawn_blocking(move || -> Result<(), TranscodeError> {
        let wav_hdr = streaming_wav_header(spec.channels, plan.target_rate_hz, plan.target_format);
        if tx.blocking_send(wav_hdr).is_err() {
            return Ok(());
        }
        let mut pipeline = PcmTransformPipeline::new(&spec, &plan, dsp_chain)?;
        let mut read_buf = SampleBuffer::with_format(spec.sample_format);
        let mut scratch_buf = SampleBuffer::with_format(plan.target_format);
        loop {
            check_cancelled(producer_cancel.as_ref())?;
            let frames = decoder.read_chunk(&mut read_buf).map_err(map_codec_err)?;
            let is_eof = frames == 0;
            if let Some(block) = pipeline.process_decoded(&read_buf, is_eof, &mut scratch_buf)? {
                let mut bytes = Vec::new();
                pack_pcm_le_bytes(block, &mut bytes);
                pipeline.reclaim_scratch(&mut scratch_buf);
                if !bytes.is_empty() && tx.blocking_send(bytes).is_err() {
                    break;
                }
            }
            if is_eof {
                break;
            }
        }
        Ok(())
    });

    let feed_stdin = async move {
        while let Some(chunk) = rx.recv().await {
            if let Err(err) = stdin.write_all(&chunk).await {
                if err.kind() == ErrorKind::BrokenPipe {
                    break;
                }
                return Err(TranscodeError::io(format!(
                    "Failed writing PCM to ffmpeg stdin: {err}"
                )));
            }
        }
        let _ = stdin.flush().await;
        drop(stdin);
        Ok::<(), TranscodeError>(())
    };

    let drain_stderr = async move {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 2048];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    if buffer.len() < 8192 {
                        let room = 8192usize.saturating_sub(buffer.len());
                        buffer.extend_from_slice(&chunk[..count.min(room)]);
                    }
                }
            }
        }
        String::from_utf8_lossy(&buffer).into_owned()
    };

    let finished = {
        let Some(child) = guard.child() else {
            return Err(TranscodeError::failed("ffmpeg child missing before wait"));
        };
        let finished = async { tokio::join!(child.wait(), drain_stderr, feed_stdin, producer) };
        tokio::pin!(finished);
        loop {
            tokio::select! {
                biased;
                outcome = &mut finished => break Some(outcome),
                _ = tokio::time::sleep(Duration::from_millis(5)), if cancel.is_some() => {
                    if cancel.as_ref().is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                        break None;
                    }
                }
            }
        }
    };

    let staged = guard.reap().await;
    let Some((status, stderr_text, stdin_res, producer_join)) = finished else {
        return Err(TranscodeError::cancelled("Transcode aborted"));
    };
    if cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        return Err(TranscodeError::cancelled("Transcode aborted"));
    }
    let producer_res = producer_join
        .map_err(|err| TranscodeError::failed(format!("Decode pipeline panicked: {err}")))?;
    producer_res?;
    let status = status
        .map_err(|error| TranscodeError::io(format!("Failed to wait for ffmpeg: {error}")))?;
    if status.success() {
        stdin_res?;
        Ok(staged)
    } else {
        let detail = stderr_text.trim();
        if detail.is_empty() {
            Err(TranscodeError::failed(format!(
                "ffmpeg exited ({})",
                status.code().unwrap_or(-1)
            )))
        } else {
            Err(TranscodeError::failed(detail))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TranscodeErrorCode;
    use rv_core::TranscodeTargetBitDepth;

    #[test]
    fn aac_encoder_falls_back_to_aac_when_platform_native_encoders_absent() {
        let dir = tempfile::tempdir().unwrap();
        let fake_ffmpeg = dir.path().join("fake_ffmpeg.sh");
        // Reports only software `aac` (no `aac_at` / `aac_mf`) for `-encoders` probe.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(
                &fake_ffmpeg,
                "#!/bin/sh\nif [ \"$1\" = \"-encoders\" ]; then\n  echo \"Encoders:\"\n  echo \" A..... aac                  AAC (Advanced Audio Coding)\"\n  exit 0\nfi\necho \"File formats:\"\necho \"  E mp4             MP4\"\n",
            )
            .unwrap();
            let mut perms = std::fs::metadata(&fake_ffmpeg).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_ffmpeg, perms).unwrap();
        }
        #[cfg(not(unix))]
        let _ = &fake_ffmpeg;

        #[cfg(unix)]
        {
            assert_eq!(
                select_aac_encoder(&fake_ffmpeg, AacEncoderPreference::Auto, 48_000),
                "aac"
            );
            assert_eq!(
                select_aac_encoder(&fake_ffmpeg, AacEncoderPreference::PlatformNative, 48_000),
                "aac"
            );
        }
        // >48 kHz always selects software `aac` regardless of capability probe.
        assert_eq!(
            select_aac_encoder(
                Path::new("/nonexistent/ffmpeg"),
                AacEncoderPreference::Auto,
                96_000
            ),
            "aac"
        );
    }

    #[test]
    fn flac_pipeline_rejects_explicit_f32_and_routes_s32_to_ffmpeg_when_auto() {
        let spec_f32 = AudioStreamSpec {
            sample_rate: 48_000,
            channels: 2,
            sample_format: AudioSampleFormat::F32,
            bits_per_sample: Some(32),
        };
        let mut req_f32 = TranscodeFileRequest {
            preset_id: TranscodePresetId::Flac,
            ..Default::default()
        };
        req_f32.mastering.target_bit_depth = Some(TranscodeTargetBitDepth::Float32);
        let err = build_pipeline_plan(&spec_f32, &req_f32, &[], None)
            .expect_err("explicit Float32 FLAC must fail");
        assert_eq!(err.code, TranscodeErrorCode::InvalidInput);

        // S32 source with Auto preference routes to FFmpeg stdin rather than PureRustFlacenc.
        let spec_s32 = AudioStreamSpec {
            sample_rate: 96_000,
            channels: 2,
            sample_format: AudioSampleFormat::S32,
            bits_per_sample: Some(24),
        };
        let req_auto = TranscodeFileRequest {
            preset_id: TranscodePresetId::Flac,
            encoder_preferences: rv_core::EncoderPreferences {
                flac_encoder: FlacEncoderPreference::Auto,
                ..Default::default()
            },
            ..Default::default()
        };
        let plan_auto = build_pipeline_plan(&spec_s32, &req_auto, &[], None).unwrap();
        assert!(matches!(
            plan_auto.backend,
            TargetBackend::FfmpegStdin { .. }
        ));
        assert_eq!(plan_auto.target_format, AudioSampleFormat::S32);

        // PureRustFlacenc with no explicit bit-depth coerces S32 -> S24, whereas >8ch fails cleanly.
        let spec_10ch = AudioStreamSpec {
            sample_rate: 48_000,
            channels: 10,
            sample_format: AudioSampleFormat::S24,
            bits_per_sample: Some(24),
        };
        let req_pure = TranscodeFileRequest {
            preset_id: TranscodePresetId::Flac,
            encoder_preferences: rv_core::EncoderPreferences {
                flac_encoder: FlacEncoderPreference::PureRustFlacenc,
                ..Default::default()
            },
            ..Default::default()
        };
        let err_10ch = build_pipeline_plan(&spec_10ch, &req_pure, &[], None)
            .expect_err("10ch pure-Rust flacenc must reject cleanly");
        assert_eq!(err_10ch.code, TranscodeErrorCode::InvalidInput);
    }
}
