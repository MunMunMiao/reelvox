//! Switchable decoder registry routing tracks between pure-Rust engines and FFmpeg sidecar.

use std::fmt;
use std::path::PathBuf;

use rv_core::{
    AudioStreamSpec, DecoderEnginePreference, DecoderPreferences, DsdDecoderPreference,
    SacdAreaKind, SacdAreaPreference, VirtualSubtrackLocator,
};

use crate::buffer::{AudioDecoder, LogicalTrackSource};
use crate::cancel::DecodeCancelToken;
use crate::dff::open_dff;
use crate::dsf::open_dsf;
use crate::dts_guard::sniff_wrapped_bitstream_in_wav;
use crate::error::{CodecError, CodecErrorCode};
use crate::ffmpeg::FfmpegSidecarDecoder;
use crate::rf64_w64::open_rf64_or_w64;
use crate::sacd::{is_sacd_iso_file, open_sacd_subtrack, read_sacd_disc_toc};
use crate::symphonia_dec::open_symphonia;
use crate::wavpack_dsd::{open_wavpack_dsd, probe_wavpack_dsd_header};

/// Options controlling engine selection, fallback policy, and injected sidecar binaries.
#[derive(Debug, Clone, Default)]
pub struct CodecOpenOptions {
    pub preferences: DecoderPreferences,
    pub known_spec: Option<AudioStreamSpec>,
    pub ffmpeg_path: Option<PathBuf>,
    pub ffprobe_path: Option<PathBuf>,
    pub cancel: Option<DecodeCancelToken>,
}

/// Active decoder plus telemetry flags describing fallback and DTS-in-WAV interception.
pub struct OpenedDecoder {
    pub decoder: Box<dyn AudioDecoder>,
    pub fallback_engaged: bool,
    pub dts_in_wav_detected: bool,
}

impl fmt::Debug for OpenedDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenedDecoder")
            .field("backend_id", &self.decoder.backend_id())
            .field("spec", self.decoder.spec())
            .field("fallback_engaged", &self.fallback_engaged)
            .field("dts_in_wav_detected", &self.dts_in_wav_detected)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormatFamily {
    LosslessPcm,
    UncompressedPcm,
    LossyAudio,
    DsfAudio,
    DffAudio,
    WavPackMaybeDsd,
    SacdIso,
    SidecarOnly,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineChoice {
    Native,
    Ffmpeg,
    PureRustDsf,
    PureRustDff,
    PureRustWavPackDsd,
}

/// Central codec entry point selecting `Rf64W64`, `Symphonia`, or `FfmpegSidecar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderRegistry;

impl DecoderRegistry {
    /// Opens `source` honoring [`CodecOpenOptions`] and `DtsWavGuard` safety rules.
    pub fn open(
        source: &LogicalTrackSource,
        options: &CodecOpenOptions,
    ) -> Result<OpenedDecoder, CodecError> {
        if options
            .cancel
            .as_ref()
            .is_some_and(DecodeCancelToken::is_cancelled)
        {
            return Err(CodecError::cancelled("Decode cancelled before open"));
        }

        let meta = std::fs::metadata(&source.path).map_err(|err| {
            CodecError::io(format!(
                "Cannot access audio file {}: {err}",
                source.path.display()
            ))
        })?;
        if !meta.is_file() {
            return Err(CodecError::io("Audio source must be a regular file"));
        }

        // Security guard: sniff WAV/RF64/W64 containers for wrapped DTS / IEC-61937 bitstreams
        // before any PCM decoder can touch them. Never fall back to PCM on detection.
        if may_be_wav_container(source)
            && let Some(bitstream) = sniff_wrapped_bitstream_in_wav(&source.path)?
        {
            tracing::warn!(
                path = %source.path.display(),
                ?bitstream,
                "DtsWavGuard intercepted non-PCM bitstream in WAV; routing to FFmpeg sidecar"
            );
            let Some(ffmpeg_path) = options.ffmpeg_path.as_deref() else {
                return Err(CodecError::sidecar_unavailable(
                    "DTS/IEC-61937 bitstream in WAV requires FFmpeg sidecar (refusing raw PCM playback)",
                ));
            };
            let decoder = FfmpegSidecarDecoder::open(
                source,
                Some(ffmpeg_path),
                options.ffprobe_path.as_deref(),
                None,
                Some(bitstream),
                options.cancel.clone(),
            )
            .map_err(|err| {
                if err.code == CodecErrorCode::Cancelled {
                    err
                } else {
                    CodecError::unsupported_bitstream_in_wav(err.message)
                }
            })?;
            return Ok(OpenedDecoder {
                decoder: Box::new(decoder),
                fallback_engaged: false,
                dts_in_wav_detected: true,
            });
        }

        if let Some(subtrack) = source.subtrack {
            match subtrack {
                VirtualSubtrackLocator::Sacd { area, track_no } => {
                    let decoder = open_sacd_subtrack(source, area, track_no)?;
                    return Ok(OpenedDecoder {
                        decoder,
                        fallback_engaged: false,
                        dts_in_wav_detected: false,
                    });
                }
                VirtualSubtrackLocator::DffTrack { .. } => {
                    return open_with_fallback(
                        EngineChoice::PureRustDff,
                        EngineChoice::Ffmpeg,
                        options.preferences.dsd_audio == DsdDecoderPreference::FfmpegSidecar,
                        source,
                        options,
                    );
                }
            }
        }

        let family = classify_format_family(source);
        match family {
            FormatFamily::SacdIso => {
                if is_sacd_iso_file(&source.path) {
                    let toc = read_sacd_disc_toc(&source.path)?;
                    let preferred_area = match options.preferences.sacd_area_preference {
                        SacdAreaPreference::PreferMultichannel => SacdAreaKind::Multichannel,
                        SacdAreaPreference::PreferStereo | SacdAreaPreference::ImportBoth => {
                            SacdAreaKind::Stereo
                        }
                    };
                    let area = toc
                        .areas
                        .iter()
                        .find(|a| a.area == preferred_area && !a.tracks.is_empty())
                        .or_else(|| toc.areas.iter().find(|a| !a.tracks.is_empty()))
                        .ok_or_else(|| CodecError::corrupt("SACD ISO contains no audio tracks"))?;
                    let track_no = area.tracks.first().map_or(1, |t| t.track_no);
                    let decoder = open_sacd_subtrack(source, area.area, track_no)?;
                    return Ok(OpenedDecoder {
                        decoder,
                        fallback_engaged: false,
                        dts_in_wav_detected: false,
                    });
                }
                return Err(CodecError::unsupported(
                    "ISO image is not a valid Scarlet Book SACD disc",
                ));
            }
            FormatFamily::DsfAudio => {
                return open_with_fallback(
                    EngineChoice::PureRustDsf,
                    EngineChoice::Ffmpeg,
                    options.preferences.dsd_audio == DsdDecoderPreference::FfmpegSidecar,
                    source,
                    options,
                );
            }
            FormatFamily::DffAudio => {
                return open_with_fallback(
                    EngineChoice::PureRustDff,
                    EngineChoice::Ffmpeg,
                    options.preferences.dsd_audio == DsdDecoderPreference::FfmpegSidecar,
                    source,
                    options,
                );
            }
            FormatFamily::WavPackMaybeDsd => {
                if probe_wavpack_dsd_header(&source.path)?.is_some() {
                    return open_with_fallback(
                        EngineChoice::PureRustWavPackDsd,
                        EngineChoice::Ffmpeg,
                        options.preferences.dsd_audio == DsdDecoderPreference::FfmpegSidecar,
                        source,
                        options,
                    );
                }
                let decoder = open_ffmpeg(source, options)?;
                return Ok(OpenedDecoder {
                    decoder,
                    fallback_engaged: false,
                    dts_in_wav_detected: false,
                });
            }
            FormatFamily::SidecarOnly => {
                let decoder = open_ffmpeg(source, options)?;
                return Ok(OpenedDecoder {
                    decoder,
                    fallback_engaged: false,
                    dts_in_wav_detected: false,
                });
            }
            FormatFamily::LosslessPcm
            | FormatFamily::UncompressedPcm
            | FormatFamily::LossyAudio
            | FormatFamily::Unknown => {}
        }

        let pref = match family {
            FormatFamily::LosslessPcm => options.preferences.lossless_pcm,
            FormatFamily::UncompressedPcm => options.preferences.uncompressed_pcm,
            FormatFamily::LossyAudio => options.preferences.lossy_audio,
            FormatFamily::Unknown => DecoderEnginePreference::Auto,
            FormatFamily::DsfAudio
            | FormatFamily::DffAudio
            | FormatFamily::WavPackMaybeDsd
            | FormatFamily::SacdIso
            | FormatFamily::SidecarOnly => unreachable!(),
        };

        let prefer_ffmpeg = pref == DecoderEnginePreference::FfmpegSidecar;
        open_with_fallback(
            EngineChoice::Native,
            EngineChoice::Ffmpeg,
            prefer_ffmpeg,
            source,
            options,
        )
    }
}

fn open_with_fallback(
    pure_engine: EngineChoice,
    sidecar_engine: EngineChoice,
    prefer_sidecar: bool,
    source: &LogicalTrackSource,
    options: &CodecOpenOptions,
) -> Result<OpenedDecoder, CodecError> {
    let (primary, secondary) = if prefer_sidecar {
        (sidecar_engine, pure_engine)
    } else {
        (pure_engine, sidecar_engine)
    };

    match try_engine(primary, source, options) {
        Ok(decoder) => Ok(OpenedDecoder {
            decoder,
            fallback_engaged: false,
            dts_in_wav_detected: false,
        }),
        Err(primary_err) => {
            if !options.preferences.auto_fallback
                || matches!(
                    primary_err.code,
                    CodecErrorCode::Io | CodecErrorCode::Cancelled
                )
            {
                return Err(primary_err);
            }
            match try_engine(secondary, source, options) {
                Ok(decoder) => {
                    tracing::debug!(
                        path = %source.path.display(),
                        error = %primary_err,
                        fallback_backend = ?decoder.backend_id(),
                        "Primary decoder failed; engaged fallback backend"
                    );
                    Ok(OpenedDecoder {
                        decoder,
                        fallback_engaged: true,
                        dts_in_wav_detected: false,
                    })
                }
                Err(_) => Err(primary_err),
            }
        }
    }
}

fn try_engine(
    engine: EngineChoice,
    source: &LogicalTrackSource,
    options: &CodecOpenOptions,
) -> Result<Box<dyn AudioDecoder>, CodecError> {
    match engine {
        EngineChoice::Native => open_native(source),
        EngineChoice::Ffmpeg => open_ffmpeg(source, options),
        EngineChoice::PureRustDsf => open_dsf(source),
        EngineChoice::PureRustDff => open_dff(source),
        EngineChoice::PureRustWavPackDsd => open_wavpack_dsd(source),
    }
}

fn open_native(source: &LogicalTrackSource) -> Result<Box<dyn AudioDecoder>, CodecError> {
    if let Some(decoder) = open_rf64_or_w64(source)? {
        return Ok(decoder);
    }
    open_symphonia(source)
}

fn open_ffmpeg(
    source: &LogicalTrackSource,
    options: &CodecOpenOptions,
) -> Result<Box<dyn AudioDecoder>, CodecError> {
    let dec = FfmpegSidecarDecoder::open(
        source,
        options.ffmpeg_path.as_deref(),
        options.ffprobe_path.as_deref(),
        options.known_spec.as_ref(),
        None,
        options.cancel.clone(),
    )?;
    Ok(Box::new(dec))
}

fn may_be_wav_container(source: &LogicalTrackSource) -> bool {
    let ext = source
        .path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let container = source
        .container_hint
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());
    matches!(
        ext.as_deref(),
        None | Some("wav" | "wave" | "rf64" | "bwf" | "bw64" | "w64")
    ) || matches!(
        container.as_deref(),
        Some("wav" | "wave" | "rf64" | "bwf" | "bw64" | "w64")
    )
}

fn classify_format_family(source: &LogicalTrackSource) -> FormatFamily {
    let codec = source
        .codec_hint
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());
    if let Some(c) = codec.as_deref() {
        match c {
            "dsf" => return FormatFamily::DsfAudio,
            "dff" | "dsdiff" => return FormatFamily::DffAudio,
            "wavpack" | "wv" => return FormatFamily::WavPackMaybeDsd,
            "sacd" | "iso" => return FormatFamily::SacdIso,
            "opus" | "ape" | "tak" | "tta" | "shorten" | "shn" | "mpc" | "wma" | "wmav1"
            | "wmav2" | "wmapro" | "wmalossless" | "dts" | "dca" | "dtshd" | "ac3" | "eac3"
            | "mlp" | "truehd" | "thd" => {
                return FormatFamily::SidecarOnly;
            }
            "flac" | "alac" => return FormatFamily::LosslessPcm,
            "pcm" | "wav" | "rf64" | "bwf" | "w64" | "aiff" | "caf" => {
                return FormatFamily::UncompressedPcm;
            }
            "mp3" | "aac" | "vorbis" => return FormatFamily::LossyAudio,
            _ => {}
        }
    }

    let ext = source
        .path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let container = source
        .container_hint
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());

    match ext.as_deref().or(container.as_deref()) {
        Some("dsf") => FormatFamily::DsfAudio,
        Some("dff" | "dsdiff") => FormatFamily::DffAudio,
        Some("wv" | "wavpack") => FormatFamily::WavPackMaybeDsd,
        Some("iso") => FormatFamily::SacdIso,
        Some("flac" | "alac") => FormatFamily::LosslessPcm,
        Some(
            "wav" | "wave" | "rf64" | "bwf" | "bw64" | "w64" | "aiff" | "aif" | "aifc" | "caf",
        ) => FormatFamily::UncompressedPcm,
        Some("mp3" | "aac" | "m4a" | "m4b" | "mp4" | "ogg" | "oga" | "vorbis" | "mka" | "mkv") => {
            FormatFamily::LossyAudio
        }
        Some(
            "opus" | "ape" | "tak" | "tta" | "shn" | "shorten" | "mpc" | "wma" | "asf" | "dts"
            | "dtshd" | "ac3" | "eac3" | "mlp" | "truehd" | "thd",
        ) => FormatFamily::SidecarOnly,
        _ => FormatFamily::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_core::{DecoderBackendId, DecoderEnginePreference, DecoderPreferences};
    use std::fs;
    use tempfile::TempDir;

    fn build_dts_wrapped_wav() -> Vec<u8> {
        let frame_stride = 4096_usize;
        let fsize = 3583_u16;
        let nblks = 31_u16;
        let pregap = 16 * 1024;
        let mut data = vec![0_u8; pregap + 2 * frame_stride];
        for i in 0..2 {
            let off = pregap + i * frame_stride;
            let w0: u16 = 0x1FFF;
            let w1: u16 = 0xE800;
            let w2: u16 = 0x07F0 | ((nblks >> 4) & 0x7);
            let w3: u16 = ((nblks & 0xF) << 10) | ((fsize >> 4) & 0x3FF);
            let w4: u16 = ((fsize & 0xF) << 10) | (2 << 4) | 3;
            data[off..off + 2].copy_from_slice(&w0.to_le_bytes());
            data[off + 2..off + 4].copy_from_slice(&w1.to_le_bytes());
            data[off + 4..off + 6].copy_from_slice(&w2.to_le_bytes());
            data[off + 6..off + 8].copy_from_slice(&w3.to_le_bytes());
            data[off + 8..off + 10].copy_from_slice(&w4.to_le_bytes());
        }
        let data_len = u32::try_from(data.len()).unwrap();
        let mut wav = Vec::with_capacity(44 + data.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&44_100_u32.to_le_bytes());
        wav.extend_from_slice(&(44_100_u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(&data);
        wav
    }

    #[test]
    fn dts_in_wav_overrides_symphonia_preference_and_never_falls_back_to_pcm() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("dts_cd.wav");
        fs::write(&path, build_dts_wrapped_wav()).unwrap();

        let source = LogicalTrackSource::from_path(&path);
        let opts = CodecOpenOptions {
            preferences: DecoderPreferences {
                uncompressed_pcm: DecoderEnginePreference::Symphonia,
                auto_fallback: true,
                ..DecoderPreferences::default()
            },
            ffmpeg_path: None,
            ffprobe_path: None,
            ..CodecOpenOptions::default()
        };

        let err = DecoderRegistry::open(&source, &opts).unwrap_err();
        assert!(
            matches!(
                err.code,
                CodecErrorCode::SidecarUnavailable | CodecErrorCode::UnsupportedBitstreamInWav
            ),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn classifies_sidecar_only_formats_without_ffmpeg_as_sidecar_unavailable() {
        let dir = TempDir::new().unwrap();
        let opus = dir.path().join("track.opus");
        fs::write(&opus, b"OggS").unwrap();

        let opts = CodecOpenOptions::default();
        let err = DecoderRegistry::open(&LogicalTrackSource::from_path(&opus), &opts).unwrap_err();
        assert_eq!(err.code, CodecErrorCode::SidecarUnavailable);

        for ext in ["mlp", "truehd", "thd", "dtshd"] {
            let p = dir.path().join(format!("surround.{ext}"));
            fs::write(&p, b"stub").unwrap();
            let err = DecoderRegistry::open(&LogicalTrackSource::from_path(&p), &opts).unwrap_err();
            assert_eq!(err.code, CodecErrorCode::SidecarUnavailable, "{ext}");
        }
    }

    #[test]
    fn opens_normal_wav_via_symphonia_by_default() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("clean.wav");
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + 16_u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&44_100_u32.to_le_bytes());
        wav.extend_from_slice(&(44_100_u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&[0_u8; 16]);
        fs::write(&path, wav).unwrap();

        let opened = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&path),
            &CodecOpenOptions::default(),
        )
        .unwrap();
        assert_eq!(opened.decoder.backend_id(), DecoderBackendId::Symphonia);
        assert!(!opened.fallback_engaged);
        assert!(!opened.dts_in_wav_detected);
    }

    #[test]
    fn routes_dsf_dff_wv_dsd_and_sacd_iso_and_honors_dsd_preference() {
        use crate::{SampleBuffer, open_dsf_encoder, open_wavpack_dsd_encoder};
        use rv_core::{
            AudioSampleFormat, AudioStreamSpec, DsdDecoderPreference, SacdAreaKind,
            VirtualSubtrackLocator,
        };
        use std::path::Path;

        let dir = TempDir::new().unwrap();
        let dsd_spec = AudioStreamSpec {
            sample_rate: 2_822_400,
            channels: 2,
            bits_per_sample: Some(1),
            sample_format: AudioSampleFormat::Dsd1,
        };
        let dsd_bytes = vec![0x69_u8; 64 * 2];

        // 1) DSF routes to PureRustDsd by default and honors FfmpegSidecar preference
        let dsf_path = dir.path().join("sample.dsf");
        let mut dsf_enc = open_dsf_encoder(&dsf_path, dsd_spec.clone()).unwrap();
        dsf_enc
            .write_block(&SampleBuffer::Dsd(dsd_bytes.clone()))
            .unwrap();
        dsf_enc.finalize().unwrap();

        let opened_dsf = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&dsf_path),
            &CodecOpenOptions::default(),
        )
        .unwrap();
        assert_eq!(
            opened_dsf.decoder.backend_id(),
            DecoderBackendId::PureRustDsd
        );
        assert!(!opened_dsf.fallback_engaged);

        let sidecar_pref = CodecOpenOptions {
            preferences: DecoderPreferences {
                dsd_audio: DsdDecoderPreference::FfmpegSidecar,
                auto_fallback: false,
                ..DecoderPreferences::default()
            },
            ..CodecOpenOptions::default()
        };
        let err_dsf =
            DecoderRegistry::open(&LogicalTrackSource::from_path(&dsf_path), &sidecar_pref)
                .unwrap_err();
        assert_eq!(err_dsf.code, CodecErrorCode::SidecarUnavailable);

        // 2) WavPack DSD routes to PureRustDsd, while PCM WavPack routes to FfmpegSidecar
        let wv_dsd_path = dir.path().join("dsd.wv");
        let mut wv_enc = open_wavpack_dsd_encoder(&wv_dsd_path, dsd_spec).unwrap();
        wv_enc.write_block(&SampleBuffer::Dsd(dsd_bytes)).unwrap();
        wv_enc.finalize().unwrap();

        let opened_wv_dsd = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&wv_dsd_path),
            &CodecOpenOptions::default(),
        )
        .unwrap();
        assert_eq!(
            opened_wv_dsd.decoder.backend_id(),
            DecoderBackendId::PureRustDsd
        );

        let err_wv_sidecar =
            DecoderRegistry::open(&LogicalTrackSource::from_path(&wv_dsd_path), &sidecar_pref)
                .unwrap_err();
        assert_eq!(err_wv_sidecar.code, CodecErrorCode::SidecarUnavailable);

        let wv_pcm_path = dir.path().join("pcm.wv");
        let mut pcm_blk = vec![0_u8; 40];
        pcm_blk[0..4].copy_from_slice(b"wvpk");
        pcm_blk[4..8].copy_from_slice(&32_u32.to_le_bytes());
        pcm_blk[8..10].copy_from_slice(&0x0410_u16.to_le_bytes());
        pcm_blk[12..16].copy_from_slice(&100_u32.to_le_bytes());
        pcm_blk[20..24].copy_from_slice(&100_u32.to_le_bytes());
        pcm_blk[24..28].copy_from_slice(&(0x1800_u32 | (9 << 23)).to_le_bytes());
        fs::write(&wv_pcm_path, pcm_blk).unwrap();
        let err_wv_pcm = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&wv_pcm_path),
            &CodecOpenOptions::default(),
        )
        .unwrap_err();
        assert_eq!(err_wv_pcm.code, CodecErrorCode::SidecarUnavailable);

        // 3) DFF routes to PureRustDsd (using TagLib empty10ms.dff fixture)
        let dff_fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../taglib/tests/data/empty10ms.dff");
        let opened_dff = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&dff_fixture),
            &CodecOpenOptions::default(),
        )
        .unwrap();
        assert_eq!(
            opened_dff.decoder.backend_id(),
            DecoderBackendId::PureRustDsd
        );

        // 4) SACD ISO routes to ScarletBook, while non-SACD ISO is rejected
        let (sacd_iso_bytes, _, _) = crate::sacd::tests::build_dual_area_sacd_iso();
        let sacd_iso_path = dir.path().join("album.iso");
        fs::write(&sacd_iso_path, sacd_iso_bytes).unwrap();

        let opened_sacd_default = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&sacd_iso_path),
            &CodecOpenOptions::default(),
        )
        .unwrap();
        assert_eq!(
            opened_sacd_default.decoder.backend_id(),
            DecoderBackendId::ScarletBook
        );
        assert_eq!(opened_sacd_default.decoder.spec().channels, 2);

        // Bare .iso honors SacdAreaPreference::PreferMultichannel
        let mc_pref_opts = CodecOpenOptions {
            preferences: DecoderPreferences {
                sacd_area_preference: SacdAreaPreference::PreferMultichannel,
                ..DecoderPreferences::default()
            },
            ..CodecOpenOptions::default()
        };
        let opened_sacd_prefer_mc = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&sacd_iso_path),
            &mc_pref_opts,
        )
        .unwrap();
        assert_eq!(
            opened_sacd_prefer_mc.decoder.backend_id(),
            DecoderBackendId::ScarletBook
        );
        assert_eq!(opened_sacd_prefer_mc.decoder.spec().channels, 6);

        let opened_sacd_mc = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&sacd_iso_path).with_subtrack(Some(
                VirtualSubtrackLocator::Sacd {
                    area: SacdAreaKind::Multichannel,
                    track_no: 1,
                },
            )),
            &CodecOpenOptions::default(),
        )
        .unwrap();
        assert_eq!(
            opened_sacd_mc.decoder.backend_id(),
            DecoderBackendId::ScarletBook
        );
        assert_eq!(opened_sacd_mc.decoder.spec().channels, 6);

        let non_sacd_iso = dir.path().join("data.iso");
        let mut iso9660 = vec![0_u8; 515 * 2048];
        iso9660[16 * 2048 + 1..16 * 2048 + 6].copy_from_slice(b"CD001");
        fs::write(&non_sacd_iso, iso9660).unwrap();
        let err_non_sacd = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&non_sacd_iso),
            &CodecOpenOptions::default(),
        )
        .unwrap_err();
        assert_eq!(err_non_sacd.code, CodecErrorCode::UnsupportedFormat);
    }
}
