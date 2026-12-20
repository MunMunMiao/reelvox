//! Pure-Rust Symphonia decoder preserving native integer/float sample formats and exact CUE bounds.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom};

use rv_core::{AudioSampleFormat, AudioStreamSpec, DecoderBackendId, MqaStreamInfo};
use symphonia::core::audio::sample::{SampleFormat, i24, u24};
use symphonia::core::audio::{Audio, GenericAudioBufferRef};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_AAC, CODEC_ID_ALAC, CODEC_ID_FLAC, CODEC_ID_PCM_ALAW, CODEC_ID_PCM_F32BE,
    CODEC_ID_PCM_F32BE_PLANAR, CODEC_ID_PCM_F32LE, CODEC_ID_PCM_F32LE_PLANAR, CODEC_ID_PCM_F64BE,
    CODEC_ID_PCM_F64BE_PLANAR, CODEC_ID_PCM_F64LE, CODEC_ID_PCM_F64LE_PLANAR, CODEC_ID_PCM_MULAW,
    CODEC_ID_PCM_S8, CODEC_ID_PCM_S8_PLANAR, CODEC_ID_PCM_S16BE, CODEC_ID_PCM_S16BE_PLANAR,
    CODEC_ID_PCM_S16LE, CODEC_ID_PCM_S16LE_PLANAR, CODEC_ID_PCM_S24BE, CODEC_ID_PCM_S24BE_PLANAR,
    CODEC_ID_PCM_S24LE, CODEC_ID_PCM_S24LE_PLANAR, CODEC_ID_PCM_S32BE, CODEC_ID_PCM_S32BE_PLANAR,
    CODEC_ID_PCM_S32LE, CODEC_ID_PCM_S32LE_PLANAR, CODEC_ID_PCM_U8, CODEC_ID_PCM_U8_PLANAR,
    CODEC_ID_PCM_U16BE, CODEC_ID_PCM_U16BE_PLANAR, CODEC_ID_PCM_U16LE, CODEC_ID_PCM_U16LE_PLANAR,
    CODEC_ID_PCM_U24BE, CODEC_ID_PCM_U24BE_PLANAR, CODEC_ID_PCM_U24LE, CODEC_ID_PCM_U24LE_PLANAR,
    CODEC_ID_PCM_U32BE, CODEC_ID_PCM_U32BE_PLANAR, CODEC_ID_PCM_U32LE, CODEC_ID_PCM_U32LE_PLANAR,
};
use symphonia::core::codecs::audio::{
    AudioCodecId, AudioCodecParameters, AudioDecoder as SymphoniaAudioDecoder, AudioDecoderOptions,
};
use symphonia::core::errors::{Error as SymphoniaError, SeekErrorKind};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{TimeBase, Timestamp};

use crate::buffer::{AudioDecoder, LogicalTrackSource, SampleBuffer, resolve_cue_bounds};
use crate::error::CodecError;
use crate::mqa::detect_mqa_from_tags_and_s24_frames;

const BUF_READER_CAPACITY: usize = 64 * 1024;
/// Lossy codecs (MP3/AAC/Vorbis) use overlapped MDCT windows and bit reservoirs that can span
/// up to ~8–10 low-bitrate frames; seeking 16384 frames (~0.37s) early and discarding decoded
/// samples `< abs_frame` warms up both bit reservoir and MDCT filterbank state cleanly.
const LOSSY_SEEK_PREROLL_FRAMES: u64 = 16_384;

fn needs_lossy_seek_preroll(codec: AudioCodecId) -> bool {
    !matches!(
        codec,
        CODEC_ID_FLAC
            | CODEC_ID_ALAC
            | CODEC_ID_PCM_S32LE
            | CODEC_ID_PCM_S32LE_PLANAR
            | CODEC_ID_PCM_S32BE
            | CODEC_ID_PCM_S32BE_PLANAR
            | CODEC_ID_PCM_S24LE
            | CODEC_ID_PCM_S24LE_PLANAR
            | CODEC_ID_PCM_S24BE
            | CODEC_ID_PCM_S24BE_PLANAR
            | CODEC_ID_PCM_S16LE
            | CODEC_ID_PCM_S16LE_PLANAR
            | CODEC_ID_PCM_S16BE
            | CODEC_ID_PCM_S16BE_PLANAR
            | CODEC_ID_PCM_S8
            | CODEC_ID_PCM_S8_PLANAR
            | CODEC_ID_PCM_U32LE
            | CODEC_ID_PCM_U32LE_PLANAR
            | CODEC_ID_PCM_U32BE
            | CODEC_ID_PCM_U32BE_PLANAR
            | CODEC_ID_PCM_U24LE
            | CODEC_ID_PCM_U24LE_PLANAR
            | CODEC_ID_PCM_U24BE
            | CODEC_ID_PCM_U24BE_PLANAR
            | CODEC_ID_PCM_U16LE
            | CODEC_ID_PCM_U16LE_PLANAR
            | CODEC_ID_PCM_U16BE
            | CODEC_ID_PCM_U16BE_PLANAR
            | CODEC_ID_PCM_U8
            | CODEC_ID_PCM_U8_PLANAR
            | CODEC_ID_PCM_F32LE
            | CODEC_ID_PCM_F32LE_PLANAR
            | CODEC_ID_PCM_F32BE
            | CODEC_ID_PCM_F32BE_PLANAR
            | CODEC_ID_PCM_F64LE
            | CODEC_ID_PCM_F64LE_PLANAR
            | CODEC_ID_PCM_F64BE
            | CODEC_ID_PCM_F64BE_PLANAR
            | CODEC_ID_PCM_ALAW
            | CODEC_ID_PCM_MULAW
    )
}

struct BufferedSeekableFile {
    reader: BufReader<File>,
    byte_len: Option<u64>,
    seekable: bool,
}

impl BufferedSeekableFile {
    fn open(path: &std::path::Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        Ok(Self {
            reader: BufReader::with_capacity(BUF_READER_CAPACITY, file),
            byte_len: Some(meta.len()),
            seekable: meta.is_file(),
        })
    }
}

impl Read for BufferedSeekableFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buf)
    }
}

impl Seek for BufferedSeekableFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.reader.seek(pos)
    }
}

impl MediaSource for BufferedSeekableFile {
    fn is_seekable(&self) -> bool {
        self.seekable
    }

    fn byte_len(&self) -> Option<u64> {
        self.byte_len
    }
}

/// Opens a track with Symphonia in pure Rust, preserving native bit depth (`S16`/`S24`/`S32`/`F32`/`F64`)
/// and enforcing sample-exact CUE `[cue_start_ms, cue_end_ms)` boundaries.
pub fn open_symphonia(source: &LogicalTrackSource) -> Result<Box<dyn AudioDecoder>, CodecError> {
    let hint = build_hint(source);
    let mut format = match probe_with_hint(source, hint.as_ref()) {
        Ok(format) => format,
        Err(first_err) if hint.is_some() => probe_with_hint(source, None).map_err(|_| first_err)?,
        Err(err) => return Err(err),
    };

    let mqa_tags = collect_symphonia_metadata(&mut *format);
    let track = format
        .default_track(TrackType::Audio)
        .or_else(|| {
            format.tracks().iter().find(|t| {
                t.codec_params
                    .as_ref()
                    .and_then(CodecParameters::audio)
                    .is_some_and(|p| p.sample_rate.is_some())
            })
        })
        .ok_or_else(|| CodecError::unsupported("No audio track found in container"))?;

    let track_id = track.id;
    let time_base = track.time_base;
    let track_num_frames = track.num_frames;
    let track_duration = track.duration;
    let initial_params = track
        .codec_params
        .as_ref()
        .and_then(CodecParameters::audio)
        .cloned()
        .ok_or_else(|| CodecError::unsupported("No audio codec parameters on track"))?;

    if initial_params.codec == CODEC_ID_AAC {
        validate_aac_lc_supported(&initial_params)?;
    }

    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&initial_params, &AudioDecoderOptions::default())
        .map_err(map_symphonia_err)?;

    let params = decoder.codec_params().clone();
    let (fallback_rate, fallback_channels) = {
        let last = decoder.last_decoded();
        let spec = last.spec();
        (spec.rate(), spec.channels().count())
    };

    let sample_rate = params
        .sample_rate
        .filter(|&sr| sr > 0)
        .unwrap_or(fallback_rate);
    if sample_rate == 0 {
        return Err(CodecError::unsupported("Audio stream missing sample rate"));
    }
    let channels_count = params
        .channels
        .as_ref()
        .map(|c| c.count())
        .unwrap_or(fallback_channels);
    let channels_count = u16::try_from(channels_count)
        .ok()
        .filter(|&c| c > 0)
        .ok_or_else(|| CodecError::unsupported("Audio stream missing channel count"))?;

    let raw_total_frames = track_num_frames
        .or_else(|| track_duration.map(|d| ts_to_frames(d.get(), time_base, sample_rate)));

    let alac_bit_depth = if params.codec == CODEC_ID_ALAC {
        params
            .extra_data
            .as_deref()
            .and_then(|d| d.get(5).copied())
            .filter(|&b| b > 0 && b <= 32)
    } else {
        None
    };

    let bits_per_sample = params
        .bits_per_sample
        .or(params.bits_per_coded_sample)
        .and_then(|b| u8::try_from(b).ok())
        .filter(|&b| b > 0)
        .or(alac_bit_depth);
    let initial_format = infer_initial_format(&params, bits_per_sample);

    let (cue_start_frame, cue_end_frame) =
        resolve_cue_bounds(source, sample_rate, raw_total_frames);
    let logical_total_frames = cue_end_frame.map(|end| end.saturating_sub(cue_start_frame));

    let spec = AudioStreamSpec {
        sample_rate,
        channels: channels_count,
        sample_format: initial_format,
        bits_per_sample,
    };

    let mut dec = SymphoniaDecoder {
        format,
        decoder,
        track_id,
        params,
        time_base,
        spec,
        cue_start_frame,
        cue_end_frame,
        logical_total_frames,
        current_abs_frame: 0,
        skip_until_abs_frame: 0,
        pending: None,
        mqa_info: None,
        eof: false,
    };

    if cue_start_frame > 0 {
        dec.seek_abs(cue_start_frame)?;
    }

    // Decode the first packet eagerly (and buffer it) so `spec.sample_format` reflects the true
    // decoded `AudioBufferRef` variant and corrupt/unsupported first frames trigger fallback now.
    let mut first_buf = SampleBuffer::with_format(dec.spec.sample_format);
    let first_frames = dec.decode_next_chunk_internal(&mut first_buf)?;
    if first_frames > 0 {
        dec.spec.sample_format = first_buf.format();
        if dec.spec.bits_per_sample.is_none() {
            dec.spec.bits_per_sample = Some(dec.spec.sample_format.bits());
        }
        if dec.spec.channels == 2
            && dec.spec.sample_format == AudioSampleFormat::S24
            && let SampleBuffer::S24(pcm) = &first_buf
        {
            dec.mqa_info = detect_mqa_from_tags_and_s24_frames(
                (!mqa_tags.is_empty()).then_some(&mqa_tags),
                pcm,
                dec.spec.channels,
                dec.spec.sample_rate,
            );
        }
        dec.pending = Some((first_buf, first_frames));
    } else if !mqa_tags.is_empty()
        && dec.spec.channels == 2
        && dec.spec.sample_format == AudioSampleFormat::S24
    {
        dec.mqa_info = detect_mqa_from_tags_and_s24_frames(
            Some(&mqa_tags),
            &[],
            dec.spec.channels,
            dec.spec.sample_rate,
        );
    }

    Ok(Box::new(dec))
}

fn collect_symphonia_metadata(format: &mut dyn FormatReader) -> BTreeMap<String, Vec<String>> {
    let mut map = BTreeMap::new();
    let mut meta = format.metadata();
    if let Some(rev) = meta.current() {
        merge_symphonia_tags(&mut map, rev);
    }
    while meta.pop().is_some() {
        if let Some(rev) = meta.current() {
            merge_symphonia_tags(&mut map, rev);
        }
    }
    map
}

fn merge_symphonia_tags(
    map: &mut BTreeMap<String, Vec<String>>,
    rev: &symphonia::core::meta::MetadataRevision,
) {
    let all_tags = rev
        .media
        .tags
        .iter()
        .chain(rev.per_track.iter().flat_map(|pt| pt.metadata.tags.iter()));
    for tag in all_tags {
        let key = tag.raw.key.trim().to_ascii_uppercase();
        if key.is_empty() {
            continue;
        }
        let val = tag.raw.value.to_string();
        if !val.trim().is_empty() {
            map.entry(key).or_default().push(val);
        }
    }
}

fn build_hint(source: &LogicalTrackSource) -> Option<Hint> {
    let mut hint = Hint::new();
    let mut has_any = false;
    if let Some(container) = source
        .container_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        hint.with_extension(container);
        has_any = true;
    } else if let Some(ext) = source.path.extension().and_then(|e| e.to_str())
        && !ext.trim().is_empty()
    {
        hint.with_extension(ext);
        has_any = true;
    }
    has_any.then_some(hint)
}

fn probe_with_hint(
    source: &LogicalTrackSource,
    hint: Option<&Hint>,
) -> Result<Box<dyn FormatReader>, CodecError> {
    let file = BufferedSeekableFile::open(&source.path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let empty_hint = Hint::new();
    symphonia::default::get_probe()
        .probe(
            hint.unwrap_or(&empty_hint),
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(map_symphonia_err)
}

fn infer_initial_format(
    params: &AudioCodecParameters,
    bits_per_sample: Option<u8>,
) -> AudioSampleFormat {
    if let Some(sf) = params.sample_format {
        return match sf {
            SampleFormat::U8 | SampleFormat::S8 | SampleFormat::U16 | SampleFormat::S16 => {
                AudioSampleFormat::S16
            }
            SampleFormat::U24 | SampleFormat::S24 => AudioSampleFormat::S24,
            SampleFormat::U32 | SampleFormat::S32 => AudioSampleFormat::S32,
            SampleFormat::F32 => AudioSampleFormat::F32,
            SampleFormat::F64 => AudioSampleFormat::F64,
        };
    }
    if let Some(bits) = bits_per_sample {
        return match bits {
            0..=16 => AudioSampleFormat::S16,
            17..=24 => AudioSampleFormat::S24,
            _ => AudioSampleFormat::S32,
        };
    }
    AudioSampleFormat::F32
}

/// Inspects `AudioSpecificConfig` to reject HE-AAC (SBR/PS) and xHE-AAC (USAC) up front
/// because Symphonia's AAC decoder silently drops SBR/PS extension payloads.
fn validate_aac_lc_supported(params: &AudioCodecParameters) -> Result<(), CodecError> {
    let Some(extra) = params.extra_data.as_deref() else {
        return Ok(());
    };
    if extra.len() < 2 {
        return Err(CodecError::corrupt("AAC AudioSpecificConfig truncated"));
    }

    let mut reader = BitCursor::new(extra);
    let Some(otype) = read_audio_object_type(&mut reader) else {
        return Err(CodecError::corrupt("AAC AudioSpecificConfig unreadable"));
    };

    // ObjectType 2 = AAC-LC; 5 = SBR (HE-AAC v1), 29 = PS (HE-AAC v2), 42 = USAC (xHE-AAC).
    if otype == 5 || otype == 29 {
        return Err(CodecError::unsupported(
            "HE-AAC (SBR/PS) is not supported by Symphonia; use FFmpeg sidecar",
        ));
    }
    if otype == 42 {
        return Err(CodecError::unsupported(
            "xHE-AAC (USAC) is not supported by Symphonia; use FFmpeg sidecar",
        ));
    }
    if otype != 2 {
        return Err(CodecError::unsupported(format!(
            "Unsupported AAC object type {otype}; only AAC-LC is natively supported"
        )));
    }

    // Check for backward-compatible explicit SBR/PS extension signaling (sync 0x2B7) after GASpecificConfig.
    if skip_sampling_freq(&mut reader).is_none() {
        return Ok(());
    }
    if reader.read_bits(4).is_none() {
        return Ok(());
    }
    // GASpecificConfig: frameLengthFlag(1), dependsOnCoreCoder(1) [+ 14], extensionFlag(1)
    let Some(_) = reader.read_bits(1) else {
        return Ok(());
    };
    let Some(depends_on_core) = reader.read_bits(1) else {
        return Ok(());
    };
    if depends_on_core != 0 && reader.read_bits(14).is_none() {
        return Ok(());
    }
    let Some(_ext_flag) = reader.read_bits(1) else {
        return Ok(());
    };
    if reader.bits_left() >= 16
        && let Some(sync) = reader.read_bits(11)
        && sync == 0x2B7
        && let Some(ext_otype) = read_audio_object_type(&mut reader)
        && (ext_otype == 5 || ext_otype == 29)
        && reader.read_bits(1) == Some(1)
    {
        return Err(CodecError::unsupported(
            "HE-AAC backward-compatible SBR/PS signaling requires FFmpeg sidecar",
        ));
    }

    Ok(())
}

fn read_audio_object_type(cursor: &mut BitCursor<'_>) -> Option<u32> {
    let idx = cursor.read_bits(5)?;
    if idx == 31 {
        Some(cursor.read_bits(6)? + 32)
    } else {
        Some(idx)
    }
}

fn skip_sampling_freq(cursor: &mut BitCursor<'_>) -> Option<()> {
    let idx = cursor.read_bits(4)?;
    if idx == 15 {
        cursor.read_bits(24)?;
    }
    Some(())
}

struct BitCursor<'a> {
    bytes: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitCursor<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, bit_pos: 0 }
    }

    const fn bits_left(&self) -> usize {
        (self.bytes.len() * 8).saturating_sub(self.bit_pos)
    }

    fn read_bits(&mut self, count: usize) -> Option<u32> {
        if count > 32 || self.bits_left() < count {
            return None;
        }
        let mut val = 0_u32;
        for _ in 0..count {
            let byte = self.bytes[self.bit_pos / 8];
            let bit = (byte >> (7 - (self.bit_pos % 8))) & 1;
            val = (val << 1) | u32::from(bit);
            self.bit_pos += 1;
        }
        Some(val)
    }
}

struct SymphoniaDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn SymphoniaAudioDecoder>,
    track_id: u32,
    params: AudioCodecParameters,
    time_base: Option<TimeBase>,
    spec: AudioStreamSpec,
    cue_start_frame: u64,
    cue_end_frame: Option<u64>,
    logical_total_frames: Option<u64>,
    current_abs_frame: u64,
    skip_until_abs_frame: u64,
    pending: Option<(SampleBuffer, usize)>,
    mqa_info: Option<MqaStreamInfo>,
    eof: bool,
}

impl SymphoniaDecoder {
    fn seek_abs(&mut self, abs_frame: u64) -> Result<(), CodecError> {
        self.pending = None;
        if self.cue_end_frame.is_some_and(|end| abs_frame >= end) {
            self.current_abs_frame = abs_frame;
            self.skip_until_abs_frame = abs_frame;
            self.eof = true;
            return Ok(());
        }

        self.eof = false;
        self.decoder.reset();
        let seek_frame = if abs_frame > 0 && needs_lossy_seek_preroll(self.params.codec) {
            abs_frame.saturating_sub(LOSSY_SEEK_PREROLL_FRAMES)
        } else {
            abs_frame
        };
        let target_ts = frames_to_ts(seek_frame, self.time_base, self.spec.sample_rate);
        let seek_result = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Timestamp {
                ts: Timestamp::new(i64::try_from(target_ts).unwrap_or(i64::MAX)),
                track_id: self.track_id,
            },
        );
        match seek_result {
            Ok(seeked) => {
                let _ = seeked;
                self.current_abs_frame = 0;
                self.skip_until_abs_frame = abs_frame;
                Ok(())
            }
            Err(SymphoniaError::ResetRequired) => {
                self.recreate_decoder()?;
                self.current_abs_frame = 0;
                self.skip_until_abs_frame = abs_frame;
                Ok(())
            }
            Err(SymphoniaError::SeekError(SeekErrorKind::OutOfRange)) => {
                self.current_abs_frame = abs_frame;
                self.skip_until_abs_frame = abs_frame;
                self.eof = true;
                Ok(())
            }
            Err(SymphoniaError::IoError(err)) if err.kind() == ErrorKind::UnexpectedEof => {
                self.current_abs_frame = abs_frame;
                self.skip_until_abs_frame = abs_frame;
                self.eof = true;
                Ok(())
            }
            Err(err) => Err(CodecError::seek_failed(format!(
                "Symphonia seek to frame {abs_frame} failed: {err}"
            ))),
        }
    }

    fn recreate_decoder(&mut self) -> Result<(), CodecError> {
        if let Some(params) = self
            .format
            .tracks()
            .iter()
            .find(|t| t.id == self.track_id)
            .and_then(|t| t.codec_params.as_ref())
            .and_then(CodecParameters::audio)
        {
            self.params = params.clone();
        }
        self.decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&self.params, &AudioDecoderOptions::default())
            .map_err(map_symphonia_err)?;
        Ok(())
    }

    fn decode_next_chunk_internal(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        if self.eof {
            out.clear();
            return Ok(0);
        }
        if let Some(end) = self.cue_end_frame
            && self.current_abs_frame >= end
        {
            self.eof = true;
            out.clear();
            return Ok(0);
        }

        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(pkt)) => pkt,
                Ok(None) => {
                    self.eof = true;
                    out.clear();
                    return Ok(0);
                }
                Err(SymphoniaError::IoError(err)) if err.kind() == ErrorKind::UnexpectedEof => {
                    self.eof = true;
                    out.clear();
                    return Ok(0);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.recreate_decoder()?;
                    continue;
                }
                Err(err) => return Err(map_symphonia_err(err)),
            };

            if packet.track_id != self.track_id {
                continue;
            }

            let effective_pts = if packet.pts.is_negative() {
                u64::try_from(packet.pts.saturating_add(packet.trim_start).get()).unwrap_or(0)
            } else {
                u64::try_from(packet.pts.get()).unwrap_or(0)
            };
            let pkt_ts_frames = ts_to_frames(effective_pts, self.time_base, self.spec.sample_rate);
            let pkt_block_dur = packet.block_dur().get();
            let pkt_dur = packet.dur.get();
            let pkt_trim_start = packet.trim_start.get() as usize;
            let pkt_trim_end = packet.trim_end.get() as usize;

            let decoded = match self.decoder.decode(&packet) {
                Ok(buf) => buf,
                Err(SymphoniaError::ResetRequired) => {
                    self.recreate_decoder()?;
                    continue;
                }
                Err(err) => return Err(map_symphonia_err(err)),
            };

            let raw_frames = decoded.frames();
            if raw_frames == 0 {
                continue;
            }

            // Some Symphonia decoders (MP3, Vorbis) apply packet.trim_start/trim_end inside
            // `decode()`, while others (AAC, ALAC) leave raw frames untrimmed. Detect via length.
            let (trim_s, trim_e) = if (pkt_trim_start > 0 || pkt_trim_end > 0)
                && (raw_frames as u64 == pkt_block_dur)
                && pkt_trim_start + pkt_trim_end <= raw_frames
            {
                (pkt_trim_start, raw_frames - pkt_trim_end)
            } else {
                let capped = if pkt_dur > 0 && (raw_frames as u64) > pkt_dur && pkt_trim_start == 0
                {
                    raw_frames.min(pkt_dur as usize)
                } else {
                    raw_frames
                };
                (0, capped)
            };

            let pkt_frames = (trim_e - trim_s) as u64;
            if pkt_frames == 0 {
                continue;
            }

            let pkt_start = if pkt_ts_frames > 0 || self.current_abs_frame == 0 {
                pkt_ts_frames
            } else {
                self.current_abs_frame
            };
            let pkt_end = pkt_start + pkt_frames;
            if pkt_end <= self.skip_until_abs_frame {
                self.current_abs_frame = pkt_end;
                continue;
            }

            let drop_front = (self.skip_until_abs_frame.saturating_sub(pkt_start)) as usize;
            let take_end_abs = match self.cue_end_frame {
                Some(end) => pkt_end.min(end),
                None => pkt_end,
            };
            let start_abs = pkt_start + drop_front as u64;
            if take_end_abs <= start_abs {
                self.current_abs_frame = take_end_abs;
                self.eof = true;
                out.clear();
                return Ok(0);
            }

            let keep_frames = (take_end_abs - start_abs) as usize;
            let slice_start = trim_s + drop_front;
            let slice_end = slice_start + keep_frames;
            copy_audio_buffer_interleaved(
                decoded,
                slice_start,
                slice_end,
                self.spec.channels,
                self.spec.bits_per_sample,
                out,
            );

            self.current_abs_frame = start_abs + keep_frames as u64;
            self.skip_until_abs_frame = self.current_abs_frame;
            if self
                .cue_end_frame
                .is_some_and(|end| self.current_abs_frame >= end)
            {
                self.eof = true;
            }
            return Ok(keep_frames);
        }
    }
}

impl AudioDecoder for SymphoniaDecoder {
    fn spec(&self) -> &AudioStreamSpec {
        &self.spec
    }

    fn backend_id(&self) -> DecoderBackendId {
        DecoderBackendId::Symphonia
    }

    fn total_frames(&self) -> Option<u64> {
        self.logical_total_frames
    }

    fn mqa_info(&self) -> Option<MqaStreamInfo> {
        self.mqa_info
    }

    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        if let Some((pending_buf, pending_frames)) = self.pending.take() {
            *out = pending_buf;
            return Ok(pending_frames);
        }
        self.decode_next_chunk_internal(out)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError> {
        let clamped_rel = match self.logical_total_frames {
            Some(total) => target_frame.min(total),
            None => target_frame,
        };
        let abs_frame = self.cue_start_frame.saturating_add(clamped_rel);
        self.seek_abs(abs_frame)?;
        Ok(clamped_rel)
    }
}

fn ts_to_frames(ts: u64, time_base: Option<TimeBase>, sample_rate: u32) -> u64 {
    let Some(tb) = time_base else {
        return ts;
    };
    let numer = tb.numer.get();
    let denom = tb.denom.get();
    if numer == 1 && denom == sample_rate {
        return ts;
    }
    let num = u128::from(ts) * u128::from(numer) * u128::from(sample_rate);
    let den = u128::from(denom);
    u64::try_from((num + den / 2) / den).unwrap_or(u64::MAX)
}

fn frames_to_ts(frames: u64, time_base: Option<TimeBase>, sample_rate: u32) -> u64 {
    let Some(tb) = time_base else {
        return frames;
    };
    let numer = tb.numer.get();
    let denom = tb.denom.get();
    if numer == 1 && denom == sample_rate {
        return frames;
    }
    if sample_rate == 0 {
        return frames;
    }
    let num = u128::from(frames) * u128::from(denom);
    let den = u128::from(numer) * u128::from(sample_rate);
    u64::try_from(num / den).unwrap_or(u64::MAX)
}

fn copy_audio_buffer_interleaved(
    buf: GenericAudioBufferRef<'_>,
    start: usize,
    end: usize,
    expected_channels: u16,
    bits_per_sample: Option<u8>,
    out: &mut SampleBuffer,
) {
    let frames = end.saturating_sub(start);
    let ch_count = buf
        .spec()
        .channels()
        .count()
        .min(usize::from(expected_channels));
    let sample_count = frames * ch_count;

    macro_rules! copy_samples {
        ($src:expr, $fmt:expr, $variant:ident, $convert:expr) => {{
            out.reset_for($fmt);
            let SampleBuffer::$variant(dst) = out else {
                return;
            };
            dst.reserve(sample_count);
            if ch_count == 2
                && let (Some(p0), Some(p1)) = ($src.plane(0), $src.plane(1))
            {
                let c0 = &p0[start..end];
                let c1 = &p1[start..end];
                for (&s0, &s1) in c0.iter().zip(c1.iter()) {
                    dst.push(($convert)(s0));
                    dst.push(($convert)(s1));
                }
            } else {
                let planes: Vec<&[_]> = (0..ch_count).filter_map(|c| $src.plane(c)).collect();
                for f in start..end {
                    for plane in &planes {
                        dst.push(($convert)(plane[f]));
                    }
                }
            }
        }};
    }

    match buf {
        GenericAudioBufferRef::U8(b) => {
            copy_samples!(b, AudioSampleFormat::S16, S16, |s: u8| (i16::from(s) - 128)
                << 8);
        }
        GenericAudioBufferRef::S8(b) => {
            copy_samples!(b, AudioSampleFormat::S16, S16, |s: i8| i16::from(s) << 8);
        }
        GenericAudioBufferRef::U16(b) => {
            copy_samples!(
                b,
                AudioSampleFormat::S16,
                S16,
                |s: u16| (i32::from(s) - 32_768) as i16
            );
        }
        GenericAudioBufferRef::S16(b) => {
            copy_samples!(b, AudioSampleFormat::S16, S16, |s: i16| s);
        }
        GenericAudioBufferRef::U24(b) => {
            copy_samples!(b, AudioSampleFormat::S24, S24, |s: u24| {
                (s.inner() as i32) - 8_388_608
            });
        }
        GenericAudioBufferRef::S24(b) => {
            copy_samples!(b, AudioSampleFormat::S24, S24, |s: i24| s.inner());
        }
        GenericAudioBufferRef::U32(b) => {
            copy_samples!(
                b,
                AudioSampleFormat::S32,
                S32,
                |s: u32| (i64::from(s) - 2_147_483_648) as i32
            );
        }
        GenericAudioBufferRef::S32(b) => {
            // Symphonia's FLAC and ALAC decoders emit 32-bit left-shifted samples
            // (`sample << (32 - bps)`). Restore native S16 / S24 depth when applicable.
            match bits_per_sample {
                Some(1..=16) => {
                    copy_samples!(b, AudioSampleFormat::S16, S16, |s: i32| (s >> 16) as i16);
                }
                Some(17..=24) => {
                    copy_samples!(b, AudioSampleFormat::S24, S24, |s: i32| s >> 8);
                }
                _ => {
                    copy_samples!(b, AudioSampleFormat::S32, S32, |s: i32| s);
                }
            }
        }
        GenericAudioBufferRef::F32(b) => {
            copy_samples!(b, AudioSampleFormat::F32, F32, |s: f32| s);
        }
        GenericAudioBufferRef::F64(b) => {
            copy_samples!(b, AudioSampleFormat::F64, F64, |s: f64| s);
        }
    }
}

fn map_symphonia_err(err: SymphoniaError) -> CodecError {
    match err {
        SymphoniaError::IoError(e) => {
            if e.kind() == ErrorKind::UnexpectedEof {
                CodecError::corrupt(format!("Unexpected EOF: {e}"))
            } else {
                CodecError::io(e.to_string())
            }
        }
        SymphoniaError::Unsupported(msg) => CodecError::unsupported(msg),
        SymphoniaError::DecodeError(msg) => CodecError::corrupt(msg),
        SymphoniaError::SeekError(kind) => CodecError::seek_failed(format!("{kind:?}")),
        SymphoniaError::LimitError(msg) => CodecError::corrupt(msg),
        SymphoniaError::ResetRequired => CodecError::corrupt("Unexpected codec reset"),
        other => CodecError::corrupt(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CodecErrorCode;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn taglib_fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../taglib/tests/data")
            .join(name)
    }

    fn write_pcm_wav(path: &std::path::Path, sample_rate: u32, bits: u16, frames: usize) {
        let channels = 2_u16;
        let bytes_per_sample = usize::from(bits / 8);
        let block_align = channels * (bits / 8);
        let mut data = Vec::with_capacity(frames * usize::from(block_align));
        for f in 0..frames {
            let phase = (f as f64 / f64::from(sample_rate)) * 440.0 * std::f64::consts::TAU;
            let norm = phase.sin();
            for ch in 0..2 {
                let signed = if ch == 0 { norm } else { -norm };
                match bits {
                    16 => {
                        let s = (signed * 16_000.0).round() as i16;
                        data.extend_from_slice(&s.to_le_bytes());
                    }
                    24 => {
                        let s = (signed * 4_000_000.0).round() as i32;
                        let le = s.to_le_bytes();
                        data.extend_from_slice(&le[0..bytes_per_sample]);
                    }
                    _ => panic!("unsupported test bit depth"),
                }
            }
        }
        let data_len = u32::try_from(data.len()).unwrap();
        let mut wav = Vec::with_capacity(44 + data.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&bits.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(&data);
        fs::write(path, wav).unwrap();
    }

    fn build_pcm_caf(sample_rate: u32, frames: usize) -> Vec<u8> {
        let pcm_bytes = frames * 4;
        let desc_size = 32_u64;
        let data_size = 4 + pcm_bytes as u64;
        let mut out = Vec::new();
        out.extend_from_slice(b"caff");
        out.extend_from_slice(&1_u16.to_be_bytes());
        out.extend_from_slice(&0_u16.to_be_bytes());
        out.extend_from_slice(b"desc");
        out.extend_from_slice(&desc_size.to_be_bytes());
        out.extend_from_slice(&f64::from(sample_rate).to_be_bytes());
        out.extend_from_slice(b"lpcm");
        out.extend_from_slice(&0_u32.to_be_bytes()); // flags: big-endian integer
        out.extend_from_slice(&4_u32.to_be_bytes()); // bytes per packet
        out.extend_from_slice(&1_u32.to_be_bytes()); // frames per packet
        out.extend_from_slice(&2_u32.to_be_bytes()); // channels
        out.extend_from_slice(&16_u32.to_be_bytes()); // bits per channel
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_size.to_be_bytes());
        out.extend_from_slice(&0_u32.to_be_bytes()); // edit count
        for f in 0..frames {
            let s = ((f % 100) as i16) * 100;
            out.extend_from_slice(&s.to_be_bytes());
            out.extend_from_slice(&(-s).to_be_bytes());
        }
        out
    }

    #[test]
    fn preserves_native_s24_and_slices_cue_range_with_relative_seek() {
        let dir = TempDir::new().unwrap();
        let wav24 = dir.path().join("tone_24.wav");
        let sr = 44_100_u32;
        write_pcm_wav(&wav24, sr, 24, sr as usize); // 1 second

        let source = LogicalTrackSource {
            path: wav24,
            container_hint: None,
            codec_hint: None,
            cue_start_ms: Some(250),
            cue_end_ms: Some(750),
            subtrack: None,
        };
        let mut dec = open_symphonia(&source).unwrap();
        assert_eq!(dec.spec().sample_format, AudioSampleFormat::S24);
        assert_eq!(dec.spec().bits_per_sample, Some(24));

        let expected_frames = (f64::from(sr) * 0.500).round() as usize;
        assert_eq!(dec.total_frames(), Some(expected_frames as u64));

        let mut buf = SampleBuffer::with_format(AudioSampleFormat::S24);
        let mut all_samples = Vec::new();
        loop {
            let n = dec.read_chunk(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            let SampleBuffer::S24(samples) = &buf else {
                panic!("expected S24, never F32");
            };
            assert_eq!(samples.len(), n * 2);
            all_samples.extend_from_slice(samples);
        }
        assert_eq!(all_samples.len() / 2, expected_frames);

        // Verify relative seek inside CUE range matches exact sample offset
        let target = 5000_u64;
        assert_eq!(dec.seek_to_frame(target).unwrap(), target);
        let mut after = Vec::new();
        loop {
            let n = dec.read_chunk(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            let SampleBuffer::S24(samples) = &buf else {
                panic!("expected S24");
            };
            after.extend_from_slice(samples);
        }
        assert_eq!(after.len() / 2, expected_frames - target as usize);
        assert_eq!(after, all_samples[(target as usize * 2)..]);
    }

    #[test]
    fn opens_caf_and_taglib_aiff_ogg_aac_mp3_fixtures() {
        let dir = TempDir::new().unwrap();
        let caf = dir.path().join("test.caf");
        fs::write(&caf, build_pcm_caf(44_100, 1024)).unwrap();

        let mut caf_dec = open_symphonia(&LogicalTrackSource::from_path(&caf)).unwrap();
        assert_eq!(caf_dec.spec().sample_format, AudioSampleFormat::S16);
        let mut buf = SampleBuffer::with_format(AudioSampleFormat::S16);
        assert_eq!(caf_dec.read_chunk(&mut buf).unwrap(), 1024);

        for fixture in [
            "empty.aiff",
            "empty.ogg",
            "empty1s.aac",
            "empty.wav",
            "empty-seektable.flac",
            "empty_alac.m4a",
            "ape.mp3",
        ] {
            let path = taglib_fixture(fixture);
            if path.is_file() {
                let mut dec = open_symphonia(&LogicalTrackSource::from_path(&path))
                    .unwrap_or_else(|e| panic!("failed opening {fixture}: {e}"));
                let mut out = SampleBuffer::with_format(dec.spec().sample_format);
                while dec.read_chunk(&mut out).unwrap() > 0 {}
            }
        }
    }

    #[test]
    fn rejects_he_aac_and_xhe_aac_audio_specific_config() {
        // Explicit SBR (object type 5)
        let mut params = AudioCodecParameters::new();
        params.for_codec(CODEC_ID_AAC);
        params.with_extra_data(Box::new([0x2B, 0x92, 0x08, 0x00])); // otype=5 (00101)
        assert_eq!(
            validate_aac_lc_supported(&params).unwrap_err().code,
            CodecErrorCode::UnsupportedFormat
        );

        // Explicit USAC / xHE-AAC (object type 42 = 31 + 10)
        let mut params_usac = AudioCodecParameters::new();
        params_usac.for_codec(CODEC_ID_AAC);
        // 5 bits 31 (11111) + 6 bits 10 (001010) = 11111001 010...
        params_usac.with_extra_data(Box::new([0xF9, 0x40]));
        assert_eq!(
            validate_aac_lc_supported(&params_usac).unwrap_err().code,
            CodecErrorCode::UnsupportedFormat
        );

        // Normal AAC-LC (object type 2 = 00010, 44.1kHz index 4 = 0100, 2ch = 0010)
        let mut params_lc = AudioCodecParameters::new();
        params_lc.for_codec(CODEC_ID_AAC);
        params_lc.with_extra_data(Box::new([0x12, 0x10]));
        assert!(validate_aac_lc_supported(&params_lc).is_ok());
    }

    #[test]
    fn seek_to_frame_beyond_eof_clamps_cleanly_and_returns_zero_frames() {
        let dir = TempDir::new().unwrap();
        let wav = dir.path().join("short.wav");
        write_pcm_wav(&wav, 44_100, 16, 4410);

        let mut dec = open_symphonia(&LogicalTrackSource::from_path(&wav)).unwrap();
        let clamped = dec.seek_to_frame(u64::MAX).unwrap();
        assert_eq!(clamped, 4410);
        let mut out = SampleBuffer::with_format(AudioSampleFormat::S16);
        assert_eq!(dec.read_chunk(&mut out).unwrap(), 0);
    }
}
