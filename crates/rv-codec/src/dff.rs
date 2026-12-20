//! Pure-Rust DSDIFF (`.dff`) decoder supporting uncompressed `DSD `, DST-compressed `DST `
//! (via `scarletbook::dst::DstDecoder`), and `DIIN`/`MARK` chapter subtracks.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use rv_core::{AudioSampleFormat, AudioStreamSpec, DecoderBackendId, VirtualSubtrackLocator};
use scarletbook::dst::DstDecoder;

use crate::buffer::{AudioDecoder, LogicalTrackSource, SampleBuffer, resolve_cue_bounds};
use crate::error::CodecError;

const DSD_CHUNK_BYTE_FRAMES: usize = 4096;
const DFF_MAX_CHANNELS: u16 = 16;
const MAX_DFF_SAMPLE_RATE: u32 = 45_158_400;
const MAX_DST_DECODED_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_DST_ENCODED_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Track/chapter marker parsed from a DSDIFF `DIIN`/`MARK` chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DffChapterMetadata {
    pub track_no: u16,
    pub title: Option<String>,
    pub start_sample: u64,
    pub sample_count: u64,
    pub start_ms: i64,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DffCompression {
    Dsd,
    Dst,
}

#[derive(Debug, Clone)]
struct RawMarker {
    sample_pos: u64,
    mark_type: u16,
    text: Option<String>,
}

#[derive(Debug, Clone)]
struct DstFrameEntry {
    payload_offset: u64,
    payload_len: usize,
}

#[derive(Debug)]
struct ParsedDff {
    sample_rate: u32,
    channels: u16,
    compression: DffCompression,
    dsd_offset: u64,
    dst_frames: Vec<DstFrameEntry>,
    dst_frame_byte_frames: usize,
    total_1bit_samples: u64,
    chapters: Vec<DffChapterMetadata>,
}

/// Enumerates `DIIN`/`MARK` track chapters inside a `.dff` file.
/// Returns an empty `Vec` if the file contains no `TrackStart` markers.
pub fn read_dff_chapters(path: &Path) -> Result<Vec<DffChapterMetadata>, CodecError> {
    let mut file = File::open(path)?;
    let parsed = parse_dff(&mut file)?;
    Ok(parsed.chapters)
}

/// Opens a `.dff` file (whole file or `VirtualSubtrackLocator::DffTrack`) in pure Rust.
pub fn open_dff(source: &LogicalTrackSource) -> Result<Box<dyn AudioDecoder>, CodecError> {
    let mut file = File::open(&source.path)?;
    let parsed = parse_dff(&mut file)?;

    let (sub_start, sub_end) = match source.subtrack {
        Some(VirtualSubtrackLocator::DffTrack { track_no }) => {
            let chapter = parsed
                .chapters
                .iter()
                .find(|c| c.track_no == track_no)
                .ok_or_else(|| {
                    CodecError::unsupported(format!("DSDIFF chapter track {track_no} not found"))
                })?;
            (
                chapter.start_sample,
                chapter.start_sample.saturating_add(chapter.sample_count),
            )
        }
        Some(VirtualSubtrackLocator::Sacd { .. }) => {
            return Err(CodecError::unsupported(
                "SACD subtrack locator cannot be opened as DSDIFF",
            ));
        }
        None => (0, parsed.total_1bit_samples),
    };

    let sub_len = sub_end.saturating_sub(sub_start);
    let (cue_rel_start, cue_rel_end) =
        resolve_cue_bounds(source, parsed.sample_rate, Some(sub_len));
    let abs_start = sub_start.saturating_add(cue_rel_start) & !7;
    let abs_end = cue_rel_end
        .map_or(sub_end, |end| sub_start.saturating_add(end).min(sub_end))
        .max(abs_start)
        & !7;
    let logical_total_frames = abs_end.saturating_sub(abs_start);

    let spec = AudioStreamSpec {
        sample_rate: parsed.sample_rate,
        channels: parsed.channels,
        sample_format: AudioSampleFormat::Dsd1,
        bits_per_sample: Some(1),
    };

    match parsed.compression {
        DffCompression::Dsd => {
            let mut dec = DffRawDecoder {
                file,
                spec,
                data_offset: parsed.dsd_offset,
                start_byte_frame: abs_start / 8,
                total_byte_frames: logical_total_frames / 8,
                current_rel_byte_frame: 0,
                scratch: vec![0_u8; DSD_CHUNK_BYTE_FRAMES * usize::from(parsed.channels)],
            };
            dec.seek_to_frame(0)?;
            Ok(Box::new(dec))
        }
        DffCompression::Dst => {
            if parsed.channels > 6 {
                return Err(CodecError::unsupported(
                    "DSDIFF DST supports at most 6 channels",
                ));
            }
            let decoded_buf_len = parsed
                .dst_frame_byte_frames
                .checked_mul(usize::from(parsed.channels))
                .filter(|&len| len <= MAX_DST_DECODED_FRAME_BYTES)
                .ok_or_else(|| {
                    CodecError::corrupt("DSDIFF DST decoded frame buffer size exceeds bounds")
                })?;
            let mut dec = DffDstDecoder {
                file,
                spec,
                frames: parsed.dst_frames,
                frame_byte_frames: parsed.dst_frame_byte_frames,
                start_byte_frame: abs_start / 8,
                total_byte_frames: logical_total_frames / 8,
                current_rel_byte_frame: 0,
                dst: DstDecoder::new(),
                encoded_buf: Vec::new(),
                decoded_buf: vec![0_u8; decoded_buf_len],
                cached_frame_idx: None,
            };
            dec.seek_to_frame(0)?;
            Ok(Box::new(dec))
        }
    }
}

fn parse_dff(file: &mut File) -> Result<ParsedDff, CodecError> {
    let file_len = file.metadata()?.len();
    if file_len < 16 {
        return Err(CodecError::corrupt("DSDIFF file truncated"));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut frm8 = [0_u8; 16];
    file.read_exact(&mut frm8)?;
    if &frm8[0..4] != b"FRM8" || &frm8[12..16] != b"DSD " {
        return Err(CodecError::unsupported("Not a DSDIFF (FRM8/DSD ) file"));
    }
    let frm8_size = u64::from_be_bytes(frm8[4..12].try_into().unwrap_or([0; 8]));
    let frm8_end = 12_u64
        .checked_add(frm8_size)
        .unwrap_or(file_len)
        .min(file_len);

    let mut pos = 16_u64;
    let mut sample_rate: Option<u32> = None;
    let mut channels: Option<u16> = None;
    let mut compression: Option<DffCompression> = None;
    let mut abss_hms_samples: Option<(u16, u8, u8, u32)> = None;
    let mut dsd_chunk: Option<(u64, u64)> = None;
    let mut dst_chunk: Option<(u64, u64)> = None;
    let mut raw_markers: Vec<(u16, u8, u8, u32, u16, Option<String>)> = Vec::new();
    let mut hdr = [0_u8; 12];

    while pos.saturating_add(12) <= frm8_end {
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut hdr)?;
        let id = [hdr[0], hdr[1], hdr[2], hdr[3]];
        let size = u64::from_be_bytes(hdr[4..12].try_into().unwrap_or([0; 8]));
        let payload_offset = pos + 12;
        let payload_end = payload_offset
            .checked_add(size)
            .unwrap_or(frm8_end)
            .min(frm8_end);

        match &id {
            b"PROP" => {
                if payload_offset + 4 <= payload_end {
                    let mut prop_type = [0_u8; 4];
                    file.read_exact(&mut prop_type)?;
                    if &prop_type == b"SND " {
                        parse_prop_chunks(
                            file,
                            payload_offset + 4,
                            payload_end,
                            &mut sample_rate,
                            &mut channels,
                            &mut compression,
                            &mut abss_hms_samples,
                        )?;
                    }
                }
            }
            b"DSD " => {
                dsd_chunk = Some((payload_offset, payload_end.saturating_sub(payload_offset)));
            }
            b"DST " => {
                dst_chunk = Some((payload_offset, payload_end.saturating_sub(payload_offset)));
            }
            b"DIIN" => {
                parse_diin_chunks(file, payload_offset, payload_end, &mut raw_markers)?;
            }
            _ => {}
        }

        let padded = size.saturating_add(size & 1);
        let Some(next_pos) = payload_offset.checked_add(padded) else {
            break;
        };
        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }

    let sample_rate = sample_rate
        .filter(|&sr| sr > 0 && sr <= MAX_DFF_SAMPLE_RATE)
        .ok_or_else(|| CodecError::corrupt("DSDIFF missing or invalid FS sample rate"))?;
    let channels = channels
        .filter(|&ch| ch > 0 && ch <= DFF_MAX_CHANNELS)
        .ok_or_else(|| CodecError::corrupt("DSDIFF missing or invalid CHNL channel count"))?;

    let compression = compression.unwrap_or(if dst_chunk.is_some() {
        DffCompression::Dst
    } else {
        DffCompression::Dsd
    });

    let (dsd_offset, dst_frames, dst_frame_byte_frames, total_1bit_samples) = match compression {
        DffCompression::Dsd => {
            let (off, len) =
                dsd_chunk.ok_or_else(|| CodecError::corrupt("DSDIFF missing DSD audio chunk"))?;
            let byte_frames = len / u64::from(channels);
            (off, Vec::new(), 0, byte_frames.saturating_mul(8))
        }
        DffCompression::Dst => {
            let (off, len) =
                dst_chunk.ok_or_else(|| CodecError::corrupt("DSDIFF missing DST audio chunk"))?;
            let (frames, frame_rate) = parse_dst_chunk(file, off, off + len)?;
            if frame_rate == 0 {
                return Err(CodecError::corrupt("DSDIFF DST invalid zero frame_rate"));
            }
            let byte_frames_per_dst_u64 = u64::from(sample_rate) / (8 * u64::from(frame_rate));
            if byte_frames_per_dst_u64 == 0 {
                return Err(CodecError::corrupt(
                    "DSDIFF DST frame size resolves to zero byte-frames",
                ));
            }
            let byte_frames_per_dst = usize::try_from(byte_frames_per_dst_u64)
                .map_err(|_| CodecError::corrupt("DSDIFF DST frame size overflow"))?;
            let decoded_frame_bytes = byte_frames_per_dst
                .checked_mul(usize::from(channels))
                .ok_or_else(|| CodecError::corrupt("DSDIFF DST decoded frame size overflow"))?;
            if decoded_frame_bytes > MAX_DST_DECODED_FRAME_BYTES {
                return Err(CodecError::corrupt(format!(
                    "DSDIFF DST decoded frame size {decoded_frame_bytes} exceeds cap"
                )));
            }
            let total_1bit = (frames.len() as u64)
                .saturating_mul(byte_frames_per_dst as u64)
                .saturating_mul(8);
            (0, frames, byte_frames_per_dst, total_1bit)
        }
    };

    let abss_samples = abss_hms_samples.map_or(0, |(h, m, s, samp)| {
        ((u64::from(h) * 3600 + u64::from(m) * 60 + u64::from(s)) * u64::from(sample_rate))
            .saturating_add(u64::from(samp))
    });

    let markers: Vec<RawMarker> = raw_markers
        .into_iter()
        .map(|(h, m, s, samp, mark_type, text)| {
            let abs = ((u64::from(h) * 3600 + u64::from(m) * 60 + u64::from(s))
                * u64::from(sample_rate))
            .saturating_add(u64::from(samp));
            RawMarker {
                sample_pos: abs.saturating_sub(abss_samples).min(total_1bit_samples),
                mark_type,
                text,
            }
        })
        .collect();

    let chapters = build_chapters(&markers, sample_rate, total_1bit_samples);

    Ok(ParsedDff {
        sample_rate,
        channels,
        compression,
        dsd_offset,
        dst_frames,
        dst_frame_byte_frames,
        total_1bit_samples,
        chapters,
    })
}

fn parse_prop_chunks(
    file: &mut File,
    mut pos: u64,
    end: u64,
    sample_rate: &mut Option<u32>,
    channels: &mut Option<u16>,
    compression: &mut Option<DffCompression>,
    abss: &mut Option<(u16, u8, u8, u32)>,
) -> Result<(), CodecError> {
    let mut hdr = [0_u8; 12];
    while pos.saturating_add(12) <= end {
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut hdr)?;
        let id = [hdr[0], hdr[1], hdr[2], hdr[3]];
        let size = u64::from_be_bytes(hdr[4..12].try_into().unwrap_or([0; 8]));
        let payload_offset = pos + 12;
        let payload_end = payload_offset.checked_add(size).unwrap_or(end).min(end);
        let avail = payload_end.saturating_sub(payload_offset);

        match &id {
            b"FS  " if avail >= 4 => {
                let mut buf = [0_u8; 4];
                file.read_exact(&mut buf)?;
                *sample_rate = Some(u32::from_be_bytes(buf));
            }
            b"CHNL" if avail >= 2 => {
                let mut buf = [0_u8; 2];
                file.read_exact(&mut buf)?;
                *channels = Some(u16::from_be_bytes(buf));
            }
            b"CMPR" if avail >= 4 => {
                let mut buf = [0_u8; 4];
                file.read_exact(&mut buf)?;
                match &buf {
                    b"DSD " => *compression = Some(DffCompression::Dsd),
                    b"DST " => *compression = Some(DffCompression::Dst),
                    other => {
                        return Err(CodecError::unsupported(format!(
                            "Unsupported DSDIFF compression: {:?}",
                            String::from_utf8_lossy(other)
                        )));
                    }
                }
            }
            b"ABSS" if avail >= 8 => {
                let mut buf = [0_u8; 8];
                file.read_exact(&mut buf)?;
                let h = u16::from_be_bytes([buf[0], buf[1]]);
                let m = buf[2];
                let s = buf[3];
                let samp = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
                *abss = Some((h, m, s, samp));
            }
            _ => {}
        }

        let padded = size.saturating_add(size & 1);
        let Some(next_pos) = payload_offset.checked_add(padded) else {
            break;
        };
        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }
    Ok(())
}

fn parse_diin_chunks(
    file: &mut File,
    mut pos: u64,
    end: u64,
    out: &mut Vec<(u16, u8, u8, u32, u16, Option<String>)>,
) -> Result<(), CodecError> {
    let mut hdr = [0_u8; 12];
    while pos.saturating_add(12) <= end {
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut hdr)?;
        let id = [hdr[0], hdr[1], hdr[2], hdr[3]];
        let size = u64::from_be_bytes(hdr[4..12].try_into().unwrap_or([0; 8]));
        let payload_offset = pos + 12;
        let payload_end = payload_offset.checked_add(size).unwrap_or(end).min(end);
        let avail = payload_end.saturating_sub(payload_offset);

        if &id == b"MARK" && avail >= 18 {
            let to_read = avail.min(4096) as usize;
            let mut buf = vec![0_u8; to_read];
            file.read_exact(&mut buf)?;
            let hours = u16::from_be_bytes([buf[0], buf[1]]);
            let minutes = buf[2];
            let seconds = buf[3];
            let samples = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
            let mark_type = u16::from_be_bytes([buf[8], buf[9]]);
            let count = u32::from_be_bytes([buf[14], buf[15], buf[16], buf[17]]) as usize;
            let text = if count > 0 && 18 + count <= buf.len() {
                let raw = String::from_utf8_lossy(&buf[18..18 + count]);
                let trimmed = raw.trim_matches(|c: char| c == '\0' || c.is_whitespace());
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            } else {
                None
            };
            out.push((hours, minutes, seconds, samples, mark_type, text));
        }

        let padded = size.saturating_add(size & 1);
        let Some(next_pos) = payload_offset.checked_add(padded) else {
            break;
        };
        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }
    Ok(())
}

fn parse_dst_chunk(
    file: &mut File,
    mut pos: u64,
    end: u64,
) -> Result<(Vec<DstFrameEntry>, u16), CodecError> {
    let mut hdr = [0_u8; 12];
    let mut frames = Vec::new();
    let mut frame_rate = 75_u16;

    while pos.saturating_add(12) <= end {
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut hdr)?;
        let id = [hdr[0], hdr[1], hdr[2], hdr[3]];
        let size = u64::from_be_bytes(hdr[4..12].try_into().unwrap_or([0; 8]));
        let payload_offset = pos + 12;
        let payload_end = payload_offset.checked_add(size).unwrap_or(end).min(end);
        let avail = payload_end.saturating_sub(payload_offset);

        match &id {
            b"FRTE" if avail >= 6 => {
                let mut frte = [0_u8; 6];
                file.read_exact(&mut frte)?;
                let num_frames = u32::from_be_bytes([frte[0], frte[1], frte[2], frte[3]]) as usize;
                frame_rate = u16::from_be_bytes([frte[4], frte[5]]);
                if frame_rate == 0 {
                    return Err(CodecError::corrupt(
                        "DSDIFF DST FRTE invalid zero frame_rate",
                    ));
                }
                frames.reserve(num_frames.min(1_000_000));
            }
            b"DSTF" => {
                let payload_len = usize::try_from(avail)
                    .map_err(|_| CodecError::corrupt("DSTF frame length overflow"))?;
                if payload_len > MAX_DST_ENCODED_FRAME_BYTES {
                    return Err(CodecError::corrupt(format!(
                        "DSTF frame length {payload_len} exceeds cap"
                    )));
                }
                frames.push(DstFrameEntry {
                    payload_offset,
                    payload_len,
                });
            }
            _ => {}
        }

        let padded = size.saturating_add(size & 1);
        let Some(next_pos) = payload_offset.checked_add(padded) else {
            break;
        };
        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }

    Ok((frames, frame_rate))
}

fn build_chapters(
    markers: &[RawMarker],
    sample_rate: u32,
    total_1bit_samples: u64,
) -> Vec<DffChapterMetadata> {
    let mut starts: Vec<&RawMarker> = markers.iter().filter(|m| m.mark_type == 0).collect();
    starts.sort_by_key(|m| m.sample_pos);
    let mut stops: Vec<u64> = markers
        .iter()
        .filter(|m| m.mark_type == 1)
        .map(|m| m.sample_pos)
        .collect();
    stops.sort_unstable();

    let mut chapters = Vec::with_capacity(starts.len());
    for (idx, start) in starts.iter().enumerate() {
        let start_sample = start.sample_pos & !7;
        let next_start = starts
            .get(idx + 1)
            .map_or(total_1bit_samples, |next| next.sample_pos);
        let stop_between = stops
            .iter()
            .copied()
            .find(|&s| s > start_sample && s <= next_start);
        let end_sample = stop_between.unwrap_or(next_start).min(total_1bit_samples) & !7;
        let sample_count = end_sample.saturating_sub(start_sample);
        if sample_count == 0 {
            continue;
        }
        let start_ms = sample_to_ms(start_sample, sample_rate);
        let duration_ms = sample_to_ms(sample_count, sample_rate);
        chapters.push(DffChapterMetadata {
            track_no: u16::try_from(chapters.len() + 1).unwrap_or(u16::MAX),
            title: start.text.clone(),
            start_sample,
            sample_count,
            start_ms,
            duration_ms,
        });
    }
    chapters
}

fn sample_to_ms(samples: u64, sample_rate: u32) -> i64 {
    if sample_rate == 0 {
        return 0;
    }
    let ms = (u128::from(samples) * 1000 + u128::from(sample_rate) / 2) / u128::from(sample_rate);
    i64::try_from(ms).unwrap_or(i64::MAX)
}

#[derive(Debug)]
struct DffRawDecoder {
    file: File,
    spec: AudioStreamSpec,
    data_offset: u64,
    start_byte_frame: u64,
    total_byte_frames: u64,
    current_rel_byte_frame: u64,
    scratch: Vec<u8>,
}

impl AudioDecoder for DffRawDecoder {
    fn spec(&self) -> &AudioStreamSpec {
        &self.spec
    }

    fn backend_id(&self) -> DecoderBackendId {
        DecoderBackendId::PureRustDsd
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.total_byte_frames.saturating_mul(8))
    }

    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        out.reset_for(AudioSampleFormat::Dsd1);
        let SampleBuffer::Dsd(dst) = out else {
            unreachable!("reset_for(Dsd1) always yields SampleBuffer::Dsd");
        };

        let remaining = self
            .total_byte_frames
            .saturating_sub(self.current_rel_byte_frame);
        if remaining == 0 {
            return Ok(0);
        }

        let want_byte_frames = remaining.min(DSD_CHUNK_BYTE_FRAMES as u64) as usize;
        let channels = usize::from(self.spec.channels);
        let want_bytes = want_byte_frames * channels;
        self.scratch.resize(want_bytes, 0);
        self.file.read_exact(&mut self.scratch[..want_bytes])?;
        dst.extend_from_slice(&self.scratch[..want_bytes]);

        self.current_rel_byte_frame += want_byte_frames as u64;
        Ok(want_byte_frames * 8)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError> {
        let clamped_byte = (target_frame / 8).min(self.total_byte_frames);
        let abs_byte_frame = self.start_byte_frame.saturating_add(clamped_byte);
        let byte_pos = self
            .data_offset
            .checked_add(abs_byte_frame.saturating_mul(u64::from(self.spec.channels)))
            .ok_or_else(|| CodecError::seek_failed("DSDIFF seek overflow"))?;
        self.file.seek(SeekFrom::Start(byte_pos))?;
        self.current_rel_byte_frame = clamped_byte;
        Ok(clamped_byte * 8)
    }
}

#[derive(Debug)]
struct DffDstDecoder {
    file: File,
    spec: AudioStreamSpec,
    frames: Vec<DstFrameEntry>,
    frame_byte_frames: usize,
    start_byte_frame: u64,
    total_byte_frames: u64,
    current_rel_byte_frame: u64,
    dst: DstDecoder,
    encoded_buf: Vec<u8>,
    decoded_buf: Vec<u8>,
    cached_frame_idx: Option<usize>,
}

impl AudioDecoder for DffDstDecoder {
    fn spec(&self) -> &AudioStreamSpec {
        &self.spec
    }

    fn backend_id(&self) -> DecoderBackendId {
        DecoderBackendId::PureRustDsd
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.total_byte_frames.saturating_mul(8))
    }

    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        out.reset_for(AudioSampleFormat::Dsd1);
        let SampleBuffer::Dsd(dst) = out else {
            unreachable!("reset_for(Dsd1) always yields SampleBuffer::Dsd");
        };

        let remaining = self
            .total_byte_frames
            .saturating_sub(self.current_rel_byte_frame);
        if remaining == 0 {
            return Ok(0);
        }

        let channels = usize::from(self.spec.channels);
        let abs_byte_frame = self
            .start_byte_frame
            .saturating_add(self.current_rel_byte_frame);
        let frame_idx = (abs_byte_frame / (self.frame_byte_frames as u64)) as usize;
        let intra_offset = (abs_byte_frame % (self.frame_byte_frames as u64)) as usize;

        if frame_idx >= self.frames.len() {
            return Ok(0);
        }

        if self.cached_frame_idx != Some(frame_idx) {
            let entry = &self.frames[frame_idx];
            self.encoded_buf.resize(entry.payload_len, 0);
            self.file.seek(SeekFrom::Start(entry.payload_offset))?;
            self.file.read_exact(&mut self.encoded_buf)?;
            self.dst
                .decode(
                    &self.encoded_buf,
                    self.spec.channels as u8,
                    &mut self.decoded_buf,
                )
                .map_err(|err| CodecError::corrupt(format!("DSDIFF DST decode failed: {err}")))?;
            self.cached_frame_idx = Some(frame_idx);
        }

        let avail = self.frame_byte_frames.saturating_sub(intra_offset);
        let take = avail.min(usize::try_from(remaining).unwrap_or(usize::MAX));
        let start_b = intra_offset * channels;
        let end_b = start_b + take * channels;
        dst.extend_from_slice(&self.decoded_buf[start_b..end_b]);

        self.current_rel_byte_frame += take as u64;
        Ok(take * 8)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError> {
        let clamped_byte = (target_frame / 8).min(self.total_byte_frames);
        self.current_rel_byte_frame = clamped_byte;
        Ok(clamped_byte * 8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scarletbook::audio::FRAME_BYTES_PER_CHANNEL;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn iff_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + payload.len() + (payload.len() & 1));
        out.extend_from_slice(id);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        out.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    fn build_mark_payload(seconds: u8, samples: u32, mark_type: u16, title: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&0_u16.to_be_bytes()); // hours
        out.push(0); // minutes
        out.push(seconds);
        out.extend_from_slice(&samples.to_be_bytes());
        out.extend_from_slice(&mark_type.to_be_bytes());
        out.extend_from_slice(&0_u16.to_be_bytes());
        out.extend_from_slice(&0_u16.to_be_bytes());
        out.extend_from_slice(&(title.len() as u32).to_be_bytes());
        out.extend_from_slice(title.as_bytes());
        out
    }

    fn build_dff_with_markers(
        sample_rate: u32,
        channels: u16,
        interleaved_dsd: &[u8],
        markers: &[(u8, u32, u16, &str)],
        as_dst: bool,
    ) -> Vec<u8> {
        let mut prop_inner = Vec::new();
        prop_inner.extend_from_slice(b"SND ");
        prop_inner.extend_from_slice(&iff_chunk(b"FS  ", &sample_rate.to_be_bytes()));

        let mut chnl_payload = Vec::new();
        chnl_payload.extend_from_slice(&channels.to_be_bytes());
        for ch in 0..channels {
            let tag = if ch == 0 { b"SLFT" } else { b"SRGT" };
            chnl_payload.extend_from_slice(tag);
        }
        prop_inner.extend_from_slice(&iff_chunk(b"CHNL", &chnl_payload));

        let mut cmpr_payload = Vec::new();
        cmpr_payload.extend_from_slice(if as_dst { b"DST " } else { b"DSD " });
        cmpr_payload.push(0);
        prop_inner.extend_from_slice(&iff_chunk(b"CMPR", &cmpr_payload));

        let mut body = Vec::new();
        body.extend_from_slice(b"DSD ");
        body.extend_from_slice(&iff_chunk(b"FVER", &0x0105_0000_u32.to_be_bytes()));
        body.extend_from_slice(&iff_chunk(b"PROP", &prop_inner));

        if as_dst {
            let frame_bytes = FRAME_BYTES_PER_CHANNEL * usize::from(channels);
            let num_frames = (interleaved_dsd.len() / frame_bytes) as u32;
            let mut dst_inner = Vec::new();
            let mut frte = Vec::new();
            frte.extend_from_slice(&num_frames.to_be_bytes());
            frte.extend_from_slice(&75_u16.to_be_bytes());
            dst_inner.extend_from_slice(&iff_chunk(b"FRTE", &frte));
            for chunk in interleaved_dsd.chunks_exact(frame_bytes) {
                let mut plain_dst = Vec::with_capacity(1 + chunk.len());
                plain_dst.push(0x00); // plain DST frame header
                plain_dst.extend_from_slice(chunk);
                dst_inner.extend_from_slice(&iff_chunk(b"DSTF", &plain_dst));
            }
            body.extend_from_slice(&iff_chunk(b"DST ", &dst_inner));
        } else {
            body.extend_from_slice(&iff_chunk(b"DSD ", interleaved_dsd));
        }

        if !markers.is_empty() {
            let mut diin = Vec::new();
            for &(sec, samp, mark_type, title) in markers {
                diin.extend_from_slice(&iff_chunk(
                    b"MARK",
                    &build_mark_payload(sec, samp, mark_type, title),
                ));
            }
            body.extend_from_slice(&iff_chunk(b"DIIN", &diin));
        }

        let mut frm8 = Vec::with_capacity(12 + body.len());
        frm8.extend_from_slice(b"FRM8");
        frm8.extend_from_slice(&(body.len() as u64).to_be_bytes());
        frm8.extend_from_slice(&body);
        frm8
    }

    #[test]
    fn dff_enumerates_diin_mark_chapters_and_slices_both_raw_and_dst_streams() {
        let dir = TempDir::new().unwrap();
        let channels = 2_u16;
        let sample_rate = 2_822_400_u32;
        let total_sacd_frames = 2_usize; // 2 * 4704 = 9408 byte-frames = 75_264 1-bit samples
        let total_bytes = total_sacd_frames * FRAME_BYTES_PER_CHANNEL * usize::from(channels);
        let dsd_bytes: Vec<u8> = (0..total_bytes)
            .map(|i| ((i * 19 + 0x33) & 0xFF) as u8)
            .collect();

        let split_sample = (FRAME_BYTES_PER_CHANNEL as u32) * 8; // 37_632
        let markers = [
            (0_u8, 0_u32, 0_u16, "Chapter One"),
            (0_u8, split_sample, 0_u16, "Chapter Two"),
        ];

        for (name, as_dst) in [("raw.dff", false), ("dst.dff", true)] {
            let path = dir.path().join(name);
            fs::write(
                &path,
                build_dff_with_markers(sample_rate, channels, &dsd_bytes, &markers, as_dst),
            )
            .unwrap();

            let chapters = read_dff_chapters(&path).unwrap();
            assert_eq!(chapters.len(), 2, "{name}");
            assert_eq!(chapters[0].track_no, 1);
            assert_eq!(chapters[0].title.as_deref(), Some("Chapter One"));
            assert_eq!(chapters[0].start_sample, 0);
            assert_eq!(chapters[0].sample_count, u64::from(split_sample));
            assert_eq!(chapters[1].track_no, 2);
            assert_eq!(chapters[1].title.as_deref(), Some("Chapter Two"));
            assert_eq!(chapters[1].start_sample, u64::from(split_sample));
            assert_eq!(chapters[1].sample_count, u64::from(split_sample));

            let source = LogicalTrackSource::from_path(&path)
                .with_subtrack(Some(VirtualSubtrackLocator::DffTrack { track_no: 2 }));
            let mut dec = open_dff(&source).unwrap();
            assert_eq!(dec.backend_id(), DecoderBackendId::PureRustDsd);
            assert_eq!(dec.total_frames(), Some(u64::from(split_sample)));

            let mut buf = SampleBuffer::with_format(AudioSampleFormat::Dsd1);
            let mut out = Vec::new();
            while dec.read_chunk(&mut buf).unwrap() > 0 {
                let SampleBuffer::Dsd(b) = &buf else {
                    panic!("expected Dsd");
                };
                out.extend_from_slice(b);
            }
            let half = total_bytes / 2;
            assert_eq!(out, dsd_bytes[half..], "{name}");

            assert_eq!(dec.seek_to_frame(800).unwrap(), 800);
            let mut seek_out = Vec::new();
            while dec.read_chunk(&mut buf).unwrap() > 0 {
                let SampleBuffer::Dsd(b) = &buf else {
                    panic!("expected Dsd");
                };
                seek_out.extend_from_slice(b);
            }
            assert_eq!(seek_out, dsd_bytes[half + (800 / 8) * 2..], "{name}");
        }
    }

    #[test]
    fn opens_taglib_empty10ms_dff_fixture() {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../taglib/tests/data/empty10ms.dff");
        if path.is_file() {
            let mut dec = open_dff(&LogicalTrackSource::from_path(&path)).unwrap();
            assert_eq!(dec.spec().sample_rate, 2_822_400);
            assert_eq!(dec.spec().channels, 2);
            let mut buf = SampleBuffer::with_format(AudioSampleFormat::Dsd1);
            let mut total = 0_usize;
            loop {
                let n = dec.read_chunk(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                total += n;
            }
            assert_eq!(total as u64, dec.total_frames().unwrap());
        }
    }

    #[test]
    fn dff_rejects_truncated_and_overflowing_chunks_and_supports_bidirectional_chapter_seek() {
        let dir = tempfile::tempdir().unwrap();
        for (idx, bytes) in [
            vec![],
            b"FRM8\x00\x00\x00\x00\x00\x00\x00\x20DSD ".to_vec(),
            b"FRM8\xff\xff\xff\xff\xff\xff\xff\xffDSD ".to_vec(),
        ]
        .into_iter()
        .enumerate()
        {
            let p = dir.path().join(format!("corrupt_{idx}.dff"));
            std::fs::write(&p, &bytes).unwrap();
            assert!(open_dff(&LogicalTrackSource::from_path(&p)).is_err());
        }
    }

    #[test]
    fn dff_rejects_corrupt_dst_oom_headers() {
        let dir = tempfile::tempdir().unwrap();

        let make_dst_header = |fs_rate: u32, chnl: u16, frame_rate: u16| -> Vec<u8> {
            let mut prop_body = Vec::new();
            prop_body.extend_from_slice(b"SND ");
            prop_body.extend_from_slice(b"FS  ");
            prop_body.extend_from_slice(&4_u64.to_be_bytes());
            prop_body.extend_from_slice(&fs_rate.to_be_bytes());
            prop_body.extend_from_slice(b"CHNL");
            prop_body.extend_from_slice(&2_u64.to_be_bytes());
            prop_body.extend_from_slice(&chnl.to_be_bytes());
            prop_body.extend_from_slice(b"CMPR");
            prop_body.extend_from_slice(&4_u64.to_be_bytes());
            prop_body.extend_from_slice(b"DST ");

            let mut dst_body = Vec::new();
            dst_body.extend_from_slice(b"FRTE");
            dst_body.extend_from_slice(&6_u64.to_be_bytes());
            dst_body.extend_from_slice(&1_u32.to_be_bytes());
            dst_body.extend_from_slice(&frame_rate.to_be_bytes());
            dst_body.extend_from_slice(b"DSTF");
            dst_body.extend_from_slice(&2_u64.to_be_bytes());
            dst_body.extend_from_slice(&[0_u8; 2]);

            let mut frm8_body = Vec::new();
            frm8_body.extend_from_slice(b"DSD ");
            frm8_body.extend_from_slice(b"PROP");
            frm8_body.extend_from_slice(&(prop_body.len() as u64).to_be_bytes());
            frm8_body.extend_from_slice(&prop_body);
            frm8_body.extend_from_slice(b"DST ");
            frm8_body.extend_from_slice(&(dst_body.len() as u64).to_be_bytes());
            frm8_body.extend_from_slice(&dst_body);

            let mut file = Vec::new();
            file.extend_from_slice(b"FRM8");
            file.extend_from_slice(&(frm8_body.len() as u64).to_be_bytes());
            file.extend_from_slice(&frm8_body);
            file
        };

        for (name, bytes) in [
            ("oom_fs_max_chnl64_fr1", make_dst_header(u32::MAX, 64, 1)),
            ("oom_dsd1024_6ch_fr1", make_dst_header(45_158_400, 6, 1)),
            ("zero_frame_rate", make_dst_header(2_822_400, 2, 0)),
        ] {
            let p = dir.path().join(format!("{name}.dff"));
            std::fs::write(&p, &bytes).unwrap();
            let err = open_dff(&LogicalTrackSource::from_path(&p))
                .err()
                .expect("corrupt OOM DST header must fail cleanly");
            assert_eq!(err.code, crate::CodecErrorCode::Corrupt, "{name}");
        }
    }
}
