//! Pure-Rust native decoder for `RF64`/`BW64` (`ds64` 64-bit WAV) and Sony `Wave64` (`.w64`).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use rv_core::{AudioSampleFormat, AudioStreamSpec, DecoderBackendId, MqaStreamInfo};

use crate::buffer::{AudioDecoder, LogicalTrackSource, SampleBuffer, resolve_cue_bounds};
use crate::error::CodecError;
use crate::mqa::detect_mqa_from_tags_and_s24_frames;

const CHUNK_FRAMES: usize = 4096;

const W64_RIFF_GUID: [u8; 16] = [
    0x72, 0x69, 0x66, 0x66, 0x2E, 0x91, 0xCF, 0x11, 0xA5, 0xD6, 0x28, 0xDB, 0x04, 0xC1, 0x00, 0x00,
];
const W64_WAVE_GUID: [u8; 16] = [
    0x77, 0x61, 0x76, 0x65, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
];
const W64_FMT_GUID: [u8; 16] = [
    0x66, 0x6D, 0x74, 0x20, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
];
const W64_DATA_GUID: [u8; 16] = [
    0x64, 0x61, 0x74, 0x61, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
];

const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawPcmEncoding {
    U8,
    S16Le,
    S24Le,
    S32Le,
    F32Le,
    F64Le,
}

impl RawPcmEncoding {
    const fn bytes_per_sample(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::S16Le => 2,
            Self::S24Le => 3,
            Self::S32Le | Self::F32Le => 4,
            Self::F64Le => 8,
        }
    }

    const fn sample_format(self) -> AudioSampleFormat {
        match self {
            Self::U8 | Self::S16Le => AudioSampleFormat::S16,
            Self::S24Le => AudioSampleFormat::S24,
            Self::S32Le => AudioSampleFormat::S32,
            Self::F32Le => AudioSampleFormat::F32,
            Self::F64Le => AudioSampleFormat::F64,
        }
    }

    const fn codec_name(self) -> &'static str {
        match self {
            Self::U8 => "pcm_u8",
            Self::S16Le => "pcm_s16le",
            Self::S24Le => "pcm_s24le",
            Self::S32Le => "pcm_s32le",
            Self::F32Le => "pcm_f32le",
            Self::F64Le => "pcm_f64le",
        }
    }
}

/// Lightweight pure-Rust header metadata for `RF64`/`BW64` and Sony `Wave64` (`.w64`) containers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rf64W64ProbeInfo {
    /// Canonical container identifier (`"rf64"` or `"w64"`).
    pub container: &'static str,
    /// Canonical PCM codec identifier (`"pcm_u8"`, `"pcm_s16le"`, `"pcm_s24le"`, `"pcm_s32le"`, `"pcm_f32le"`, `"pcm_f64le"`).
    pub codec: &'static str,
    /// Stream sample rate, channels, sample format, and valid bit depth.
    pub spec: AudioStreamSpec,
    /// Total PCM sample frames reported by the `data` / `ds64` chunk.
    pub total_frames: u64,
    /// Raw PCM payload byte length.
    pub data_bytes: u64,
}

/// Probes an `RF64`, `BW64`, or Sony `Wave64` (`.w64`) header without spawning `ffprobe`.
/// Returns `Ok(None)` if `path` does not begin with an `RF64`/`BW64`/`W64` header.
pub fn probe_rf64_or_w64_header(
    path: &std::path::Path,
) -> Result<Option<Rf64W64ProbeInfo>, CodecError> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len < 16 {
        return Ok(None);
    }

    let mut magic = [0_u8; 16];
    let head_len = read_up_to(&mut file, &mut magic)?;
    if head_len < 12 {
        return Ok(None);
    }

    let (container, layout) =
        if matches!(&magic[0..4], b"RF64" | b"BW64") && &magic[8..12] == b"WAVE" {
            ("rf64", parse_rf64(&mut file, file_len)?)
        } else if head_len == 16 && magic == W64_RIFF_GUID {
            ("w64", parse_w64(&mut file, file_len)?)
        } else {
            return Ok(None);
        };

    let total_frames = layout.data_bytes / u64::from(layout.block_align);
    Ok(Some(Rf64W64ProbeInfo {
        container,
        codec: layout.encoding.codec_name(),
        spec: layout.spec,
        total_frames,
        data_bytes: layout.data_bytes,
    }))
}

#[derive(Debug)]
struct ParsedWaveLayout {
    spec: AudioStreamSpec,
    encoding: RawPcmEncoding,
    block_align: u16,
    data_offset: u64,
    data_bytes: u64,
}

/// Opens an `RF64`, `BW64`, or Sony `Wave64` (`.w64`) PCM file directly in pure Rust.
/// Returns `Ok(None)` if the file is not `RF64`/`BW64`/`W64`.
pub fn open_rf64_or_w64(
    source: &LogicalTrackSource,
) -> Result<Option<Box<dyn AudioDecoder>>, CodecError> {
    let mut file = File::open(&source.path)?;
    let file_len = file.metadata()?.len();
    if file_len < 16 {
        return Ok(None);
    }

    let mut magic = [0_u8; 16];
    let head_len = read_up_to(&mut file, &mut magic)?;
    if head_len < 12 {
        return Ok(None);
    }

    let layout = if matches!(&magic[0..4], b"RF64" | b"BW64") && &magic[8..12] == b"WAVE" {
        parse_rf64(&mut file, file_len)?
    } else if head_len == 16 && magic == W64_RIFF_GUID {
        parse_w64(&mut file, file_len)?
    } else {
        return Ok(None);
    };

    let total_source_frames = layout.data_bytes / u64::from(layout.block_align);
    let (cue_start_frame, cue_end_opt) =
        resolve_cue_bounds(source, layout.spec.sample_rate, Some(total_source_frames));
    let cue_end_frame = cue_end_opt.unwrap_or(total_source_frames);
    let logical_total_frames = cue_end_frame.saturating_sub(cue_start_frame);

    let start_byte = layout
        .data_offset
        .saturating_add(cue_start_frame.saturating_mul(u64::from(layout.block_align)));
    file.seek(SeekFrom::Start(start_byte))?;

    let bytes_per_frame = usize::from(layout.block_align);
    let raw_buf = Vec::with_capacity(CHUNK_FRAMES * bytes_per_frame);

    let mqa_info = if layout.spec.channels == 2
        && layout.spec.sample_format == AudioSampleFormat::S24
    {
        let scan_frames = usize::try_from(logical_total_frames.min(8192)).unwrap_or(8192);
        let scan_bytes = scan_frames * bytes_per_frame;
        let mut scan_raw = vec![0_u8; scan_bytes];
        let mut read = 0_usize;
        while read < scan_bytes {
            let n = file.read(&mut scan_raw[read..])?;
            if n == 0 {
                break;
            }
            read += n;
        }
        file.seek(SeekFrom::Start(start_byte))?;
        let aligned = (read / bytes_per_frame) * bytes_per_frame;
        let (chunks, _) = scan_raw[..aligned].as_chunks::<3>();
        let pcm: Vec<i32> = chunks
            .iter()
            .map(|&[b0, b1, b2]| (i32::from(b2 as i8) << 16) | (i32::from(b1) << 8) | i32::from(b0))
            .collect();
        detect_mqa_from_tags_and_s24_frames(None, &pcm, 2, layout.spec.sample_rate)
    } else {
        None
    };

    Ok(Some(Box::new(Rf64W64PcmDecoder {
        file,
        spec: layout.spec,
        encoding: layout.encoding,
        block_align: layout.block_align,
        data_offset: layout.data_offset,
        cue_start_frame,
        logical_total_frames,
        current_rel_frame: 0,
        raw_buf,
        mqa_info,
    })))
}

fn parse_rf64(file: &mut File, file_len: u64) -> Result<ParsedWaveLayout, CodecError> {
    file.seek(SeekFrom::Start(12))?;
    let mut pos = 12_u64;
    let mut ds64_data_size: Option<u64> = None;
    let mut ds64_table: Vec<([u8; 4], u64)> = Vec::new();
    let mut fmt_info: Option<(AudioStreamSpec, RawPcmEncoding, u16)> = None;
    let mut data_chunk: Option<(u64, u64)> = None;
    let mut hdr = [0_u8; 8];

    while pos + 8 <= file_len {
        if !read_exact_or_eof(file, &mut hdr)? {
            break;
        }
        let id = [hdr[0], hdr[1], hdr[2], hdr[3]];
        let raw_size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let payload_offset = pos + 8;

        if &id == b"ds64" {
            if raw_size < 28 {
                return Err(CodecError::corrupt("RF64 ds64 chunk truncated"));
            }
            let to_read = u64::from(raw_size).min(file_len - payload_offset).min(4096) as usize;
            let mut buf = vec![0_u8; to_read];
            if !read_exact_or_eof(file, &mut buf)? || buf.len() < 28 {
                return Err(CodecError::corrupt("RF64 ds64 chunk unreadable"));
            }
            let data_sz = u64::from_le_bytes([
                buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
            ]);
            ds64_data_size = Some(data_sz);
            let table_len = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
            let mut tpos = 28_usize;
            for _ in 0..table_len {
                if tpos + 12 > buf.len() {
                    break;
                }
                let cid = [buf[tpos], buf[tpos + 1], buf[tpos + 2], buf[tpos + 3]];
                let csz = u64::from_le_bytes([
                    buf[tpos + 4],
                    buf[tpos + 5],
                    buf[tpos + 6],
                    buf[tpos + 7],
                    buf[tpos + 8],
                    buf[tpos + 9],
                    buf[tpos + 10],
                    buf[tpos + 11],
                ]);
                ds64_table.push((cid, csz));
                tpos += 12;
            }
        }

        let chunk_size = if raw_size == u32::MAX {
            if &id == b"data" {
                ds64_data_size.unwrap_or_else(|| file_len.saturating_sub(payload_offset))
            } else {
                ds64_table
                    .iter()
                    .find(|(cid, _)| cid == &id)
                    .map_or_else(|| file_len.saturating_sub(payload_offset), |(_, sz)| *sz)
            }
        } else {
            u64::from(raw_size)
        };

        if &id == b"fmt " {
            let to_read = chunk_size.min(file_len - payload_offset).min(1024) as usize;
            let mut fmt_buf = vec![0_u8; to_read];
            file.seek(SeekFrom::Start(payload_offset))?;
            if !read_exact_or_eof(file, &mut fmt_buf)? {
                return Err(CodecError::corrupt("RF64 fmt chunk truncated"));
            }
            fmt_info = Some(parse_wave_fmt_chunk(&fmt_buf)?);
        } else if &id == b"data" {
            let effective = if chunk_size == 0 {
                ds64_data_size.unwrap_or(0)
            } else {
                chunk_size
            };
            let clamped = effective.min(file_len.saturating_sub(payload_offset));
            data_chunk = Some((payload_offset, clamped));
            if fmt_info.is_some() {
                break;
            }
        }

        let padded = chunk_size.saturating_add(chunk_size & 1);
        let Some(next_pos) = payload_offset.checked_add(padded) else {
            break;
        };
        if next_pos > file_len {
            break;
        }
        file.seek(SeekFrom::Start(next_pos))?;
        pos = next_pos;
    }

    let (spec, encoding, block_align) =
        fmt_info.ok_or_else(|| CodecError::corrupt("RF64 missing fmt chunk"))?;
    let (data_offset, data_bytes) =
        data_chunk.ok_or_else(|| CodecError::corrupt("RF64 missing data chunk"))?;

    Ok(ParsedWaveLayout {
        spec,
        encoding,
        block_align,
        data_offset,
        data_bytes,
    })
}

fn parse_w64(file: &mut File, file_len: u64) -> Result<ParsedWaveLayout, CodecError> {
    if file_len < 40 {
        return Err(CodecError::corrupt("Wave64 header truncated"));
    }
    file.seek(SeekFrom::Start(24))?;
    let mut wave_guid = [0_u8; 16];
    if !read_exact_or_eof(file, &mut wave_guid)? || wave_guid != W64_WAVE_GUID {
        return Err(CodecError::corrupt("Wave64 missing WAVE GUID"));
    }

    let mut pos = 40_u64;
    let mut fmt_info: Option<(AudioStreamSpec, RawPcmEncoding, u16)> = None;
    let mut data_chunk: Option<(u64, u64)> = None;
    let mut hdr = [0_u8; 24];

    while pos + 24 <= file_len {
        if !read_exact_or_eof(file, &mut hdr)? {
            break;
        }
        let mut guid = [0_u8; 16];
        guid.copy_from_slice(&hdr[0..16]);
        let total_size = u64::from_le_bytes([
            hdr[16], hdr[17], hdr[18], hdr[19], hdr[20], hdr[21], hdr[22], hdr[23],
        ]);
        if total_size < 24 {
            return Err(CodecError::corrupt("Wave64 chunk size < 24"));
        }
        let payload_offset = pos + 24;
        let payload_size = total_size - 24;

        if guid == W64_FMT_GUID {
            let to_read = payload_size.min(file_len - payload_offset).min(1024) as usize;
            let mut fmt_buf = vec![0_u8; to_read];
            if !read_exact_or_eof(file, &mut fmt_buf)? {
                return Err(CodecError::corrupt("Wave64 fmt chunk truncated"));
            }
            fmt_info = Some(parse_wave_fmt_chunk(&fmt_buf)?);
        } else if guid == W64_DATA_GUID {
            let clamped = payload_size.min(file_len.saturating_sub(payload_offset));
            data_chunk = Some((payload_offset, clamped));
            if fmt_info.is_some() {
                break;
            }
        }

        let aligned_total = (total_size.saturating_add(7)) & !7;
        let Some(next_pos) = pos.checked_add(aligned_total) else {
            break;
        };
        if next_pos > file_len {
            break;
        }
        file.seek(SeekFrom::Start(next_pos))?;
        pos = next_pos;
    }

    let (spec, encoding, block_align) =
        fmt_info.ok_or_else(|| CodecError::corrupt("Wave64 missing fmt chunk"))?;
    let (data_offset, data_bytes) =
        data_chunk.ok_or_else(|| CodecError::corrupt("Wave64 missing data chunk"))?;

    Ok(ParsedWaveLayout {
        spec,
        encoding,
        block_align,
        data_offset,
        data_bytes,
    })
}

fn parse_wave_fmt_chunk(buf: &[u8]) -> Result<(AudioStreamSpec, RawPcmEncoding, u16), CodecError> {
    if buf.len() < 16 {
        return Err(CodecError::corrupt("Wave fmt chunk shorter than 16 bytes"));
    }
    let format_tag = u16::from_le_bytes([buf[0], buf[1]]);
    let channels = u16::from_le_bytes([buf[2], buf[3]]);
    let sample_rate = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let block_align = u16::from_le_bytes([buf[12], buf[13]]);
    let bits_per_sample = u16::from_le_bytes([buf[14], buf[15]]);

    if channels == 0 || sample_rate == 0 {
        return Err(CodecError::corrupt(
            "Wave fmt chunk has zero channels or sample rate",
        ));
    }

    let (is_float, valid_bits) = match format_tag {
        1 => (false, bits_per_sample),
        3 => (true, bits_per_sample),
        0xFFFE => {
            if buf.len() < 40 {
                return Err(CodecError::corrupt(
                    "WAVE_FORMAT_EXTENSIBLE fmt chunk shorter than 40 bytes",
                ));
            }
            let valid = u16::from_le_bytes([buf[18], buf[19]]);
            let mut subformat = [0_u8; 16];
            subformat.copy_from_slice(&buf[24..40]);
            if subformat == KSDATAFORMAT_SUBTYPE_PCM {
                (
                    false,
                    if valid > 0 && valid <= bits_per_sample {
                        valid
                    } else {
                        bits_per_sample
                    },
                )
            } else if subformat == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                (
                    true,
                    if valid > 0 && valid <= bits_per_sample {
                        valid
                    } else {
                        bits_per_sample
                    },
                )
            } else {
                return Err(CodecError::unsupported(
                    "Unsupported WAVE_FORMAT_EXTENSIBLE subformat",
                ));
            }
        }
        other => {
            return Err(CodecError::unsupported(format!(
                "Unsupported RF64/W64 format tag: 0x{other:04X}"
            )));
        }
    };

    let encoding = match (is_float, bits_per_sample) {
        (false, 8) => RawPcmEncoding::U8,
        (false, 16) => RawPcmEncoding::S16Le,
        (false, 24) => RawPcmEncoding::S24Le,
        (false, 32) => RawPcmEncoding::S32Le,
        (true, 32) => RawPcmEncoding::F32Le,
        (true, 64) => RawPcmEncoding::F64Le,
        _ => {
            return Err(CodecError::unsupported(format!(
                "Unsupported RF64/W64 PCM bit depth: {bits_per_sample} (float={is_float})"
            )));
        }
    };

    let expected_align = channels.saturating_mul(encoding.bytes_per_sample() as u16);
    if block_align != expected_align {
        return Err(CodecError::corrupt(format!(
            "Invalid Wave block_align {block_align}, expected {expected_align}"
        )));
    }

    let spec = AudioStreamSpec {
        sample_rate,
        channels,
        sample_format: encoding.sample_format(),
        bits_per_sample: u8::try_from(valid_bits).ok(),
    };

    Ok((spec, encoding, block_align))
}

#[derive(Debug)]
struct Rf64W64PcmDecoder {
    file: File,
    spec: AudioStreamSpec,
    encoding: RawPcmEncoding,
    block_align: u16,
    data_offset: u64,
    cue_start_frame: u64,
    logical_total_frames: u64,
    current_rel_frame: u64,
    raw_buf: Vec<u8>,
    mqa_info: Option<MqaStreamInfo>,
}

impl AudioDecoder for Rf64W64PcmDecoder {
    fn spec(&self) -> &AudioStreamSpec {
        &self.spec
    }

    fn backend_id(&self) -> DecoderBackendId {
        DecoderBackendId::Symphonia
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.logical_total_frames)
    }

    fn mqa_info(&self) -> Option<MqaStreamInfo> {
        self.mqa_info
    }

    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        out.reset_for(self.spec.sample_format);
        let remaining_frames = self
            .logical_total_frames
            .saturating_sub(self.current_rel_frame);
        if remaining_frames == 0 {
            return Ok(0);
        }

        let want_frames = remaining_frames.min(CHUNK_FRAMES as u64) as usize;
        let frame_bytes = usize::from(self.block_align);
        let want_bytes = want_frames * frame_bytes;
        self.raw_buf.resize(want_bytes, 0);

        let mut total_read = 0_usize;
        while total_read < want_bytes {
            let n = self.file.read(&mut self.raw_buf[total_read..])?;
            if n == 0 {
                break;
            }
            total_read += n;
        }

        let got_frames = total_read / frame_bytes;
        if got_frames == 0 {
            return Ok(0);
        }
        let aligned_bytes = got_frames * frame_bytes;
        let bytes = &self.raw_buf[..aligned_bytes];
        let samples = got_frames * usize::from(self.spec.channels);

        match (self.encoding, out) {
            (RawPcmEncoding::U8, SampleBuffer::S16(dst)) => {
                dst.reserve(samples);
                dst.extend(bytes.iter().map(|&b| (i16::from(b) - 128) << 8));
            }
            (RawPcmEncoding::S16Le, SampleBuffer::S16(dst)) => {
                dst.reserve(samples);
                let (chunks, _) = bytes.as_chunks::<2>();
                dst.extend(chunks.iter().map(|&c| i16::from_le_bytes(c)));
            }
            (RawPcmEncoding::S24Le, SampleBuffer::S24(dst)) => {
                dst.reserve(samples);
                let (chunks, _) = bytes.as_chunks::<3>();
                dst.extend(chunks.iter().map(|&[b0, b1, b2]| {
                    (i32::from(b2 as i8) << 16) | (i32::from(b1) << 8) | i32::from(b0)
                }));
            }
            (RawPcmEncoding::S32Le, SampleBuffer::S32(dst)) => {
                dst.reserve(samples);
                let (chunks, _) = bytes.as_chunks::<4>();
                dst.extend(chunks.iter().map(|&c| i32::from_le_bytes(c)));
            }
            (RawPcmEncoding::F32Le, SampleBuffer::F32(dst)) => {
                dst.reserve(samples);
                let (chunks, _) = bytes.as_chunks::<4>();
                dst.extend(chunks.iter().map(|&c| f32::from_le_bytes(c)));
            }
            (RawPcmEncoding::F64Le, SampleBuffer::F64(dst)) => {
                dst.reserve(samples);
                let (chunks, _) = bytes.as_chunks::<8>();
                dst.extend(chunks.iter().map(|&c| f64::from_le_bytes(c)));
            }
            _ => unreachable!("SampleBuffer reset_for matches spec.sample_format"),
        }

        self.current_rel_frame += got_frames as u64;
        Ok(got_frames)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError> {
        let clamped = target_frame.min(self.logical_total_frames);
        let abs_frame = self.cue_start_frame.saturating_add(clamped);
        let byte_pos = self
            .data_offset
            .saturating_add(abs_frame.saturating_mul(u64::from(self.block_align)));
        self.file.seek(SeekFrom::Start(byte_pos))?;
        self.current_rel_frame = clamped;
        Ok(clamped)
    }
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

fn read_exact_or_eof(file: &mut File, buf: &mut [u8]) -> std::io::Result<bool> {
    let n = read_up_to(file, buf)?;
    Ok(n == buf.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn build_rf64_24bit_pcm(sample_rate: u32, samples: &[[i32; 2]]) -> Vec<u8> {
        let channels = 2_u16;
        let bits = 24_u16;
        let block_align = channels * 3;
        let mut data = Vec::with_capacity(samples.len() * usize::from(block_align));
        for &[l, r] in samples {
            for s in [l, r] {
                let le = s.to_le_bytes();
                data.extend_from_slice(&le[0..3]);
            }
        }
        let data_size = data.len() as u64;
        let riff_size = 4 + (8 + 28) + (8 + 16) + (8 + data_size);

        let mut out = Vec::new();
        out.extend_from_slice(b"RF64");
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        // ds64
        out.extend_from_slice(b"ds64");
        out.extend_from_slice(&28_u32.to_le_bytes());
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(&data_size.to_le_bytes());
        out.extend_from_slice(&(samples.len() as u64).to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        // fmt
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16_u32.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        // data with 0xFFFF_FFFF placeholder so ds64.data_size is exercised
        out.extend_from_slice(b"data");
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(&data);
        out
    }

    fn build_w64_f32(sample_rate: u32, samples: &[[f32; 2]]) -> Vec<u8> {
        let channels = 2_u16;
        let bits = 32_u16;
        let block_align = channels * 4;
        let mut data = Vec::with_capacity(samples.len() * usize::from(block_align));
        for &[l, r] in samples {
            data.extend_from_slice(&l.to_le_bytes());
            data.extend_from_slice(&r.to_le_bytes());
        }
        let fmt_total = 24 + 16_u64; // 40 -> 8-byte aligned
        let data_total = 24 + data.len() as u64;
        let data_aligned = (data_total + 7) & !7;
        let riff_total = 40 + fmt_total + data_aligned;

        let mut out = Vec::new();
        out.extend_from_slice(&W64_RIFF_GUID);
        out.extend_from_slice(&riff_total.to_le_bytes());
        out.extend_from_slice(&W64_WAVE_GUID);

        out.extend_from_slice(&W64_FMT_GUID);
        out.extend_from_slice(&fmt_total.to_le_bytes());
        out.extend_from_slice(&3_u16.to_le_bytes()); // IEEE float
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());

        out.extend_from_slice(&W64_DATA_GUID);
        out.extend_from_slice(&data_total.to_le_bytes());
        out.extend_from_slice(&data);
        while out.len() % 8 != 0 {
            out.push(0);
        }
        out
    }

    #[test]
    fn decodes_rf64_24bit_with_cue_slicing_and_o1_seek() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("master.rf64");
        // 1 second at 1000 Hz = 1000 frames for exact millisecond indexing
        let samples: Vec<[i32; 2]> = (0..1000)
            .map(|i| {
                let l = (i * 1000) - 500_000;
                let r = -l;
                [l, r]
            })
            .collect();
        fs::write(&path, build_rf64_24bit_pcm(1000, &samples)).unwrap();

        let source = LogicalTrackSource {
            path,
            container_hint: None,
            codec_hint: None,
            cue_start_ms: Some(250),
            cue_end_ms: Some(750),
            subtrack: None,
        };
        let mut dec = open_rf64_or_w64(&source).unwrap().expect("RF64 opened");
        assert_eq!(dec.spec().sample_format, AudioSampleFormat::S24);
        assert_eq!(dec.total_frames(), Some(500));

        let mut buf = SampleBuffer::with_format(AudioSampleFormat::S24);
        let frames = dec.read_chunk(&mut buf).unwrap();
        assert_eq!(frames, 500);
        let SampleBuffer::S24(pcm) = &buf else {
            panic!("expected S24");
        };
        assert_eq!(pcm[0], samples[250][0]);
        assert_eq!(pcm[1], samples[250][1]);
        assert_eq!(pcm[998], samples[749][0]);
        assert_eq!(pcm[999], samples[749][1]);

        assert_eq!(dec.read_chunk(&mut buf).unwrap(), 0);

        // Seek relative to CUE start
        assert_eq!(dec.seek_to_frame(100).unwrap(), 100);
        let frames_after = dec.read_chunk(&mut buf).unwrap();
        assert_eq!(frames_after, 400);
        let SampleBuffer::S24(pcm_after) = &buf else {
            panic!("expected S24");
        };
        assert_eq!(pcm_after[0], samples[350][0]);
        assert_eq!(pcm_after[1], samples[350][1]);
    }

    #[test]
    fn decodes_sony_w64_f32_and_seeks() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("master.w64");
        let samples: Vec<[f32; 2]> = (0..480)
            .map(|i| [i as f32 / 480.0, -(i as f32 / 480.0)])
            .collect();
        fs::write(&path, build_w64_f32(48_000, &samples)).unwrap();

        let mut dec = open_rf64_or_w64(&LogicalTrackSource::from_path(&path))
            .unwrap()
            .expect("W64 opened");
        assert_eq!(dec.spec().sample_format, AudioSampleFormat::F32);
        assert_eq!(dec.total_frames(), Some(480));

        let mut buf = SampleBuffer::with_format(AudioSampleFormat::F32);
        assert_eq!(dec.read_chunk(&mut buf).unwrap(), 480);
        let SampleBuffer::F32(pcm) = &buf else {
            panic!("expected F32");
        };
        assert_eq!(pcm[0], samples[0][0]);
        assert_eq!(pcm[1], samples[0][1]);
        assert_eq!(pcm[958], samples[479][0]);
        assert_eq!(pcm[959], samples[479][1]);

        assert_eq!(dec.seek_to_frame(42).unwrap(), 42);
        assert_eq!(dec.read_chunk(&mut buf).unwrap(), 438);
        let SampleBuffer::F32(pcm2) = &buf else {
            panic!("expected F32");
        };
        assert_eq!(pcm2[0], samples[42][0]);
    }
}
