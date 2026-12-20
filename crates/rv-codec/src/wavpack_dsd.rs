//! Pure-Rust WavPack v5 (`0x410`) 1-bit DSD (`WV_DSD_FLAG`) sniffer and decoder.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use rv_core::{AudioSampleFormat, AudioStreamSpec, DecoderBackendId};

use crate::buffer::{AudioDecoder, LogicalTrackSource, SampleBuffer, resolve_cue_bounds};
use crate::error::CodecError;

const WV_DSD_FLAG: u32 = 0x8000_0000;
const WV_MONO_FLAG: u32 = 0x0000_0004;
const WV_INITIAL_BLOCK: u32 = 0x0000_0800;
const WV_FINAL_BLOCK: u32 = 0x0000_1000;

const ID_CHANNEL_INFO: u8 = 0x0D;
const ID_DSD_DATA: u8 = 0x0E;
const ID_SAMPLE_RATE: u8 = 0x27;

const WV_SAMPLE_RATES: [u32; 15] = [
    6000, 8000, 9600, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000,
    192_000,
];

const DECODE_CHUNK_BYTE_FRAMES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WavPackDsdHeaderInfo {
    pub channels: u16,
    pub sample_rate_hz: u32,
    pub total_byte_frames: Option<u64>,
    pub block_count: usize,
}

#[derive(Debug, Clone, Copy)]
struct BlockIndexEntry {
    file_offset: u64,
    block_size_bytes: u32,
    start_byte_frame: u64,
    byte_frames: u32,
    flags: u32,
    crc: u32,
}

#[derive(Debug, Clone, Copy)]
struct ParsedHeader {
    ck_size: u32,
    total_samples: Option<u64>,
    block_index: u64,
    block_samples: u32,
    flags: u32,
    crc: u32,
}

fn parse_wvpk_header(hdr: &[u8; 32]) -> Result<Option<ParsedHeader>, CodecError> {
    if &hdr[0..4] != b"wvpk" {
        return Ok(None);
    }
    let ck_size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    if ck_size < 24 {
        return Err(CodecError::corrupt("WavPack block ckSize < 24"));
    }
    let version = u16::from_le_bytes([hdr[8], hdr[9]]);
    if !(0x0402..=0x04FF).contains(&version) {
        return Err(CodecError::unsupported(format!(
            "unsupported WavPack version 0x{version:04x}"
        )));
    }
    let block_index_u8 = hdr[10];
    let total_samples_u8 = hdr[11];
    let total_lo = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
    let index_lo = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
    let block_samples = u32::from_le_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]);
    let flags = u32::from_le_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]);
    let crc = u32::from_le_bytes([hdr[28], hdr[29], hdr[30], hdr[31]]);

    let total_samples = if total_lo == u32::MAX && total_samples_u8 == u8::MAX {
        None
    } else {
        Some((u64::from(total_samples_u8) << 32) | u64::from(total_lo))
    };
    let block_index = (u64::from(block_index_u8) << 32) | u64::from(index_lo);

    Ok(Some(ParsedHeader {
        ck_size,
        total_samples,
        block_index,
        block_samples,
        flags,
        crc,
    }))
}

#[derive(Debug, Default)]
struct SubblockScan<'a> {
    dsd_data: Option<&'a [u8]>,
    custom_rate: Option<u32>,
    channel_count: Option<u16>,
}

fn scan_subblocks<'a>(body: &'a [u8]) -> Result<SubblockScan<'a>, CodecError> {
    let mut scan = SubblockScan::default();
    let mut pos = 0usize;
    while pos + 2 <= body.len() {
        let id_byte = body[pos];
        let sub_id = id_byte & 0x3F;
        let is_odd = (id_byte & 0x40) != 0;
        let is_large = (id_byte & 0x80) != 0;

        let (words, hdr_len) = if is_large {
            if pos + 4 > body.len() {
                return Err(CodecError::corrupt("truncated WavPack large subblock"));
            }
            let w = (u32::from_le_bytes([0, body[pos + 1], body[pos + 2], body[pos + 3]]) >> 8)
                as usize;
            (w, 4usize)
        } else {
            (usize::from(body[pos + 1]), 2usize)
        };

        let byte_words = words
            .checked_mul(2)
            .ok_or_else(|| CodecError::corrupt("WavPack subblock size overflow"))?;
        let end = pos
            .checked_add(hdr_len)
            .and_then(|v| v.checked_add(byte_words))
            .ok_or_else(|| CodecError::corrupt("WavPack subblock end overflow"))?;
        if end > body.len() {
            return Err(CodecError::corrupt(
                "WavPack subblock extends past block boundary",
            ));
        }
        let payload_len = if is_odd {
            byte_words.saturating_sub(1)
        } else {
            byte_words
        };
        let payload = &body[pos + hdr_len..pos + hdr_len + payload_len];

        match sub_id {
            ID_DSD_DATA => {
                scan.dsd_data = Some(payload);
            }
            ID_SAMPLE_RATE => {
                let mut sr = 0u32;
                for (i, &b) in payload.iter().take(4).enumerate() {
                    sr |= u32::from(b) << (i * 8);
                }
                if sr > 0 {
                    scan.custom_rate = Some(sr);
                }
            }
            ID_CHANNEL_INFO if !payload.is_empty() && payload[0] > 0 => {
                scan.channel_count = Some(u16::from(payload[0]));
            }
            _ => {}
        }
        pos = end;
    }
    Ok(scan)
}

fn base_sample_rate(flags: u32, custom_rate: Option<u32>) -> Result<u32, CodecError> {
    let idx = ((flags >> 23) & 0x0F) as usize;
    if idx == 15 {
        custom_rate.ok_or_else(|| {
            CodecError::corrupt("WavPack DSD custom sample rate missing ID_SAMPLE_RATE")
        })
    } else {
        Ok(WV_SAMPLE_RATES[idx])
    }
}

/// Sniffs `path` for a WavPack v5 DSD header (`WV_DSD_FLAG`).
/// Returns `Ok(None)` for PCM/float `.wv` or non-WavPack files.
pub fn probe_wavpack_dsd_header(path: &Path) -> Result<Option<WavPackDsdHeaderInfo>, CodecError> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len < 32 {
        return Ok(None);
    }

    let mut hdr_buf = [0u8; 32];
    file.read_exact(&mut hdr_buf)?;
    let Some(first) = parse_wvpk_header(&hdr_buf)? else {
        return Ok(None);
    };
    if (first.flags & WV_DSD_FLAG) == 0 {
        return Ok(None);
    }

    let body_len = usize::try_from(first.ck_size - 24)
        .map_err(|_| CodecError::corrupt("WavPack block too large"))?;
    if u64::from(first.ck_size) + 8 > file_len {
        return Err(CodecError::corrupt(
            "WavPack first block exceeds file length",
        ));
    }
    let mut body = vec![0u8; body_len];
    file.read_exact(&mut body)?;
    let scan = scan_subblocks(&body)?;

    let rate_shift = scan
        .dsd_data
        .and_then(|d| d.first().copied())
        .unwrap_or(0)
        .min(16);
    let base_rate = base_sample_rate(first.flags, scan.custom_rate)?;
    let byte_rate = base_rate
        .checked_shl(u32::from(rate_shift))
        .ok_or_else(|| CodecError::corrupt("WavPack DSD rate shift overflow"))?;
    let sample_rate_hz = byte_rate
        .checked_mul(8)
        .ok_or_else(|| CodecError::corrupt("WavPack DSD bit-rate overflow"))?;

    let channels = if let Some(ch) = scan.channel_count {
        ch
    } else if (first.flags & WV_MONO_FLAG) != 0 {
        1
    } else {
        2
    };

    // Quick block count scan when single/small file, without decoding payloads.
    let mut block_count = if first.block_samples > 0 { 1 } else { 0 };
    let mut pos = 8 + u64::from(first.ck_size);
    while pos + 32 <= file_len {
        file.seek(SeekFrom::Start(pos))?;
        if file.read_exact(&mut hdr_buf).is_err() {
            break;
        }
        let Some(blk) = parse_wvpk_header(&hdr_buf)? else {
            break;
        };
        if blk.block_samples > 0 && (blk.flags & WV_DSD_FLAG) != 0 {
            block_count += 1;
        }
        let next = pos + 8 + u64::from(blk.ck_size);
        if next <= pos || next > file_len {
            break;
        }
        pos = next;
    }

    Ok(Some(WavPackDsdHeaderInfo {
        channels,
        sample_rate_hz,
        total_byte_frames: first.total_samples,
        block_count,
    }))
}

pub fn open_wavpack_dsd(source: &LogicalTrackSource) -> Result<Box<dyn AudioDecoder>, CodecError> {
    let mut file = File::open(&source.path)?;
    let file_len = file.metadata()?.len();
    if file_len < 32 {
        return Err(CodecError::corrupt(
            "File too small to be a WavPack DSD stream",
        ));
    }

    let mut hdr_buf = [0u8; 32];
    file.read_exact(&mut hdr_buf)?;
    let first =
        parse_wvpk_header(&hdr_buf)?.ok_or_else(|| CodecError::corrupt("Missing 'wvpk' header"))?;
    if (first.flags & WV_DSD_FLAG) == 0 {
        return Err(CodecError::unsupported(
            "WavPack file is PCM/float, not 1-bit DSD",
        ));
    }

    let first_body_len = usize::try_from(first.ck_size - 24)
        .map_err(|_| CodecError::corrupt("WavPack block too large"))?;
    if u64::from(first.ck_size) + 8 > file_len {
        return Err(CodecError::corrupt("Truncated first WavPack block"));
    }
    let mut first_body = vec![0u8; first_body_len];
    file.read_exact(&mut first_body)?;
    let first_scan = scan_subblocks(&first_body)?;
    let rate_shift = first_scan
        .dsd_data
        .and_then(|d| d.first().copied())
        .unwrap_or(0)
        .min(16);
    let base_rate = base_sample_rate(first.flags, first_scan.custom_rate)?;
    let sample_rate_hz = base_rate
        .checked_shl(u32::from(rate_shift))
        .and_then(|r| r.checked_mul(8))
        .ok_or_else(|| CodecError::corrupt("WavPack DSD sample rate overflow"))?;
    let channels = if let Some(ch) = first_scan.channel_count {
        ch
    } else if (first.flags & WV_MONO_FLAG) != 0 {
        1
    } else {
        2
    };
    if channels != 1 && channels != 2 {
        return Err(CodecError::unsupported(format!(
            "WavPack DSD multichannel ({channels} ch) requires FFmpeg sidecar"
        )));
    }

    let mut blocks = Vec::new();
    let mut total_byte_frames = first.total_samples.unwrap_or(0);
    let mut pos = 0u64;
    while pos + 32 <= file_len {
        file.seek(SeekFrom::Start(pos))?;
        if file.read_exact(&mut hdr_buf).is_err() {
            break;
        }
        let Some(blk) = parse_wvpk_header(&hdr_buf)? else {
            break;
        };
        let Some(next) = pos
            .checked_add(8)
            .and_then(|p| p.checked_add(u64::from(blk.ck_size)))
        else {
            break;
        };
        if next > file_len {
            break;
        }
        if blk.block_samples > 0 && (blk.flags & WV_DSD_FLAG) != 0 {
            if (blk.flags & (WV_INITIAL_BLOCK | WV_FINAL_BLOCK))
                != (WV_INITIAL_BLOCK | WV_FINAL_BLOCK)
                && channels > 2
            {
                return Err(CodecError::unsupported(
                    "Multi-block multichannel WavPack DSD requires sidecar",
                ));
            }
            let block_size_bytes = blk
                .ck_size
                .checked_add(8)
                .ok_or_else(|| CodecError::corrupt("WavPack block ck_size overflow"))?;
            if block_size_bytes > MAX_WAVPACK_BLOCK_BYTES {
                return Err(CodecError::corrupt(format!(
                    "WavPack block size {block_size_bytes} exceeds cap"
                )));
            }
            let block_ch = if (blk.flags & WV_MONO_FLAG) != 0 {
                1usize
            } else {
                2usize
            };
            let _ = checked_dsd_output_len(blk.block_samples as usize, block_ch, "header")?;
            let start_frame = if blk.block_index == 0 && !blocks.is_empty() {
                blocks
                    .last()
                    .and_then(|b: &BlockIndexEntry| {
                        b.start_byte_frame.checked_add(u64::from(b.byte_frames))
                    })
                    .ok_or_else(|| CodecError::corrupt("WavPack DSD frame offset overflow"))?
            } else {
                blk.block_index
            };
            blocks.push(BlockIndexEntry {
                file_offset: pos,
                block_size_bytes,
                start_byte_frame: start_frame,
                byte_frames: blk.block_samples,
                flags: blk.flags,
                crc: blk.crc,
            });
            let end_frame = start_frame
                .checked_add(u64::from(blk.block_samples))
                .ok_or_else(|| CodecError::corrupt("WavPack DSD total frames overflow"))?;
            total_byte_frames = total_byte_frames.max(end_frame);
        }
        pos = next;
    }

    if blocks.is_empty() {
        return Err(CodecError::corrupt(
            "WavPack DSD file contains no DSD audio blocks",
        ));
    }

    let total_source_bits = total_byte_frames.saturating_mul(8);
    let spec = AudioStreamSpec {
        sample_rate: sample_rate_hz,
        channels,
        bits_per_sample: Some(1),
        sample_format: AudioSampleFormat::Dsd1,
    };
    let (cue_start_bits, cue_end_bits) =
        resolve_cue_bounds(source, spec.sample_rate, Some(total_source_bits));

    let mut dec = WavPackDsdDecoder {
        file,
        spec,
        blocks,
        cue_start_byte_frame: cue_start_bits / 8,
        cue_end_byte_frame: cue_end_bits
            .map(|b| b.div_ceil(8))
            .unwrap_or(total_byte_frames),
        current_block_idx: 0,
        current_block_bytes: Vec::new(),
        current_block_byte_frame_cursor: 0,
        current_byte_frame: cue_start_bits / 8,
    };
    dec.seek_byte_frame(dec.cue_start_byte_frame)?;
    Ok(Box::new(dec))
}

#[derive(Debug)]
struct WavPackDsdDecoder {
    file: File,
    spec: AudioStreamSpec,
    blocks: Vec<BlockIndexEntry>,
    cue_start_byte_frame: u64,
    cue_end_byte_frame: u64,
    current_block_idx: usize,
    current_block_bytes: Vec<u8>,
    current_block_byte_frame_cursor: usize,
    current_byte_frame: u64,
}

impl WavPackDsdDecoder {
    fn seek_byte_frame(&mut self, target_bf: u64) -> Result<(), CodecError> {
        let clamped = target_bf.clamp(self.cue_start_byte_frame, self.cue_end_byte_frame);
        self.current_byte_frame = clamped;
        self.current_block_bytes.clear();
        self.current_block_byte_frame_cursor = 0;

        if clamped >= self.cue_end_byte_frame {
            self.current_block_idx = self.blocks.len();
            return Ok(());
        }

        let blk_idx = self
            .blocks
            .partition_point(|b| b.start_byte_frame + u64::from(b.byte_frames) <= clamped);
        self.current_block_idx = blk_idx;
        if blk_idx < self.blocks.len() {
            self.decode_block(blk_idx)?;
            let skip_bf = clamped.saturating_sub(self.blocks[blk_idx].start_byte_frame) as usize;
            let total_bf_in_blk = self.current_block_bytes.len() / usize::from(self.spec.channels);
            self.current_block_byte_frame_cursor = skip_bf.min(total_bf_in_blk);
        }
        Ok(())
    }

    fn decode_block(&mut self, idx: usize) -> Result<(), CodecError> {
        let entry = self.blocks[idx];
        if entry.block_size_bytes > MAX_WAVPACK_BLOCK_BYTES {
            return Err(CodecError::corrupt(format!(
                "WavPack block size {} exceeds cap",
                entry.block_size_bytes
            )));
        }
        let mut buf = vec![0u8; entry.block_size_bytes as usize];
        self.file.seek(SeekFrom::Start(entry.file_offset))?;
        self.file.read_exact(&mut buf)?;
        let scan = scan_subblocks(&buf[32..])?;
        let dsd_payload = scan
            .dsd_data
            .ok_or_else(|| CodecError::corrupt("WavPack DSD block missing ID_DSD_DATA"))?;
        if dsd_payload.len() < 2 {
            return Err(CodecError::corrupt(
                "WavPack ID_DSD_DATA subblock shorter than 2 bytes",
            ));
        }

        let block_ch = if (entry.flags & WV_MONO_FLAG) != 0 {
            1usize
        } else {
            2usize
        };
        let byte_frames = entry.byte_frames as usize;
        let expected_bytes = byte_frames
            .checked_mul(block_ch)
            .ok_or_else(|| CodecError::corrupt("WavPack DSD block byte size overflow"))?;

        let _rate_shift = dsd_payload[0];
        let mode = dsd_payload[1];
        let decoded = match mode {
            0x00 => {
                if dsd_payload.len() < 2 + expected_bytes {
                    return Err(CodecError::corrupt(
                        "WavPack DSD mode 0x00 payload truncated",
                    ));
                }
                dsd_payload[2..2 + expected_bytes].to_vec()
            }
            0x01 => decode_dsd_mode1(&dsd_payload[2..], byte_frames, block_ch)?,
            0x03 => decode_dsd_mode3(&dsd_payload[2..], byte_frames, block_ch)?,
            other => {
                return Err(CodecError::unsupported(format!(
                    "Unsupported WavPack DSD compression mode 0x{other:02x}"
                )));
            }
        };

        let mut crc = 0xFFFF_FFFFu32;
        for &b in &decoded {
            crc = crc.wrapping_mul(3).wrapping_add(u32::from(b));
        }
        if crc != entry.crc {
            return Err(CodecError::corrupt(format!(
                "WavPack DSD block CRC mismatch: got 0x{crc:08x}, expected 0x{:08x}",
                entry.crc
            )));
        }

        self.current_block_bytes = decoded;
        self.current_block_byte_frame_cursor = 0;
        Ok(())
    }
}

impl AudioDecoder for WavPackDsdDecoder {
    fn backend_id(&self) -> DecoderBackendId {
        DecoderBackendId::PureRustDsd
    }

    fn spec(&self) -> &AudioStreamSpec {
        &self.spec
    }

    fn total_frames(&self) -> Option<u64> {
        Some(
            self.cue_end_byte_frame
                .saturating_sub(self.cue_start_byte_frame)
                .saturating_mul(8),
        )
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError> {
        let target_bf = self.cue_start_byte_frame + (target_frame / 8);
        self.seek_byte_frame(target_bf)?;
        Ok(self
            .current_byte_frame
            .saturating_sub(self.cue_start_byte_frame)
            .saturating_mul(8))
    }

    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        out.reset_for(AudioSampleFormat::Dsd1);
        let SampleBuffer::Dsd(dst) = out else {
            unreachable!();
        };

        if self.current_byte_frame >= self.cue_end_byte_frame {
            return Ok(0);
        }

        let ch = usize::from(self.spec.channels);
        let mut remaining_bf = (self.cue_end_byte_frame - self.current_byte_frame)
            .min(DECODE_CHUNK_BYTE_FRAMES as u64) as usize;

        while remaining_bf > 0 {
            let available_bf = (self.current_block_bytes.len() / ch)
                .saturating_sub(self.current_block_byte_frame_cursor);
            if available_bf == 0 {
                self.current_block_idx += 1;
                if self.current_block_idx >= self.blocks.len() {
                    break;
                }
                self.decode_block(self.current_block_idx)?;
                continue;
            }

            let take_bf = remaining_bf.min(available_bf);
            let start_byte = self.current_block_byte_frame_cursor * ch;
            let end_byte = start_byte + take_bf * ch;
            dst.extend_from_slice(&self.current_block_bytes[start_byte..end_byte]);
            self.current_block_byte_frame_cursor += take_bf;
            self.current_byte_frame += take_bf as u64;
            remaining_bf -= take_bf;
        }

        Ok((dst.len() / ch).saturating_mul(8))
    }
}

const MAX_WAVPACK_BLOCK_BYTES: u32 = 64 * 1024 * 1024;
const MAX_WAVPACK_DSD_BLOCK_BYTES: usize = 16 * 1024 * 1024;

fn checked_dsd_output_len(
    byte_frames: usize,
    channels: usize,
    mode: &str,
) -> Result<usize, CodecError> {
    if channels == 0 {
        return Err(CodecError::corrupt(format!(
            "WavPack DSD {mode} zero channel count"
        )));
    }
    let out_bytes = byte_frames.checked_mul(channels).ok_or_else(|| {
        CodecError::corrupt(format!("WavPack DSD {mode} block byte size overflow"))
    })?;
    if out_bytes > MAX_WAVPACK_DSD_BLOCK_BYTES {
        return Err(CodecError::corrupt(format!(
            "WavPack DSD {mode} block byte size {out_bytes} exceeds cap"
        )));
    }
    Ok(out_bytes)
}

fn decode_dsd_mode1(
    data: &[u8],
    byte_frames: usize,
    channels: usize,
) -> Result<Vec<u8>, CodecError> {
    if data.len() < 6 {
        return Err(CodecError::corrupt("WavPack DSD mode 0x01 truncated"));
    }
    let history_bits = data[0];
    if history_bits > 5 {
        return Err(CodecError::corrupt(format!(
            "WavPack DSD mode 0x01 invalid history_bits {history_bits}"
        )));
    }
    let max_prob = data[1];
    let bins = 1usize << history_bits;
    let mask = bins - 1;
    let mut pos = 2usize;

    let mut probs = vec![[0u8; 256]; bins];
    for bin in &mut probs {
        if max_prob == 0xFF {
            if pos + 256 > data.len() {
                return Err(CodecError::corrupt(
                    "WavPack DSD mode 0x01 probability table truncated",
                ));
            }
            bin.copy_from_slice(&data[pos..pos + 256]);
            pos += 256;
        } else {
            let mut sym = 0usize;
            while sym < 256 {
                if pos >= data.len() {
                    return Err(CodecError::corrupt(
                        "WavPack DSD mode 0x01 RLE probability table truncated",
                    ));
                }
                let code = data[pos];
                pos += 1;
                if code > max_prob {
                    let run = usize::from(code - max_prob);
                    for _ in 0..run {
                        if sym < 256 {
                            bin[sym] = 0;
                            sym += 1;
                        }
                    }
                } else {
                    bin[sym] = code;
                    sym += 1;
                }
            }
        }
    }

    let mut totals = vec![0u32; bins];
    let mut cum = vec![[0u32; 256]; bins];
    let mut lookups = Vec::with_capacity(bins);
    for h in 0..bins {
        let mut s = 0u32;
        for sym in 0..256 {
            cum[h][sym] = s;
            s += u32::from(probs[h][sym]);
        }
        if s == 0 || s > 2048 {
            return Err(CodecError::corrupt(format!(
                "WavPack DSD mode 0x01 invalid bin total {s}"
            )));
        }
        totals[h] = s;
        let mut lu = Vec::with_capacity(s as usize);
        for (sym, &cnt) in probs[h].iter().enumerate() {
            for _ in 0..cnt {
                lu.push(sym as u8);
            }
        }
        lookups.push(lu);
    }

    if pos + 4 > data.len() {
        return Err(CodecError::corrupt(
            "WavPack DSD mode 0x01 missing range coder initial value",
        ));
    }
    let mut value = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
    pos += 4;
    let mut low = 0u32;
    let mut high = 0xFFFF_FFFFu32;

    let out_bytes = checked_dsd_output_len(byte_frames, channels, "mode 0x01")?;
    let mut out = Vec::with_capacity(out_bytes);
    let mut prev = vec![0u8; channels];

    for _ in 0..byte_frames {
        for p in prev.iter_mut() {
            let h = usize::from(*p) & mask;
            let total = totals[h];
            let mut mult = (high - low) / total;
            if mult == 0 {
                if pos + 4 > data.len() {
                    return Err(CodecError::corrupt(
                        "WavPack DSD mode 0x01 truncated during range reset",
                    ));
                }
                low = 0;
                high = 0xFFFF_FFFF;
                value =
                    u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
                pos += 4;
                mult = (high - low) / total;
            }
            let z = ((value.saturating_sub(low)) / mult) as usize;
            if z >= lookups[h].len() {
                return Err(CodecError::corrupt(
                    "WavPack DSD mode 0x01 range decode out of bounds",
                ));
            }
            let sym = lookups[h][z];
            out.push(sym);
            *p = sym;

            let idx = usize::from(sym);
            low = low.wrapping_add(cum[h][idx].wrapping_mul(mult));
            high = low
                .wrapping_add(u32::from(probs[h][idx]).wrapping_mul(mult))
                .wrapping_sub(1);
            while (low >> 24) == (high >> 24) {
                low <<= 8;
                high = (high << 8) | 0xFF;
                let nb = u32::from(*data.get(pos).unwrap_or(&0));
                pos += 1;
                value = (value << 8) | nb;
            }
        }
    }

    Ok(out)
}

fn init_mode3_ptable(rate_i: u8, rate_s: u8) -> [i32; 256] {
    const DOWN: i32 = 0x0001_0000;
    const DECAY: u32 = 8;
    let mut table = [0i32; 256];
    let mut value: i32 = 0x0080_8000;
    let mut rate: i32 = i32::from(rate_i) << 8;
    let mut c = (rate + 128) >> 8;
    while c > 0 {
        c -= 1;
        value += (DOWN - value) >> DECAY;
    }
    for i in 0..128 {
        table[i] = value;
        table[255 - i] = 0x0100_FFFF - value;
        if value > DOWN {
            let delta = ((i64::from(rate) * i64::from(rate_s) + 128) >> 8) as i32;
            rate = rate.saturating_add(delta);
            let mut steps = (rate + 64) >> 7;
            while steps > 0 {
                steps -= 1;
                value += (DOWN - value) >> DECAY;
            }
        }
    }
    table
}

#[derive(Clone, Default)]
struct Mode3ChannelState {
    filter0: i32,
    filter1: i32,
    filter2: i32,
    filter3: i32,
    filter4: i32,
    filter5: i32,
    filter6: i32,
    factor: i32,
    byte: u8,
    value: i32,
}

fn decode_dsd_mode3(
    data: &[u8],
    byte_frames: usize,
    channels: usize,
) -> Result<Vec<u8>, CodecError> {
    const UP: i32 = 0x0100_00FE;
    const DOWN: i32 = 0x0001_0000;
    const DECAY: u32 = 8;
    const PRECISION: u32 = 20;
    const PRECISION_USE: u32 = 12;
    const VALUE_ONE: i32 = 1 << PRECISION;
    const RATE_S: u8 = 20;

    let hdr_bytes = channels
        .checked_mul(7)
        .and_then(|c| 2usize.checked_add(c))
        .ok_or_else(|| CodecError::corrupt("WavPack DSD mode 0x03 channel count overflow"))?;
    if data.len() < hdr_bytes + 4 {
        return Err(CodecError::corrupt("WavPack DSD mode 0x03 truncated"));
    }
    let rate_i = data[0];
    let rate_s = data[1];
    if rate_s != RATE_S {
        return Err(CodecError::corrupt(format!(
            "WavPack DSD mode 0x03 invalid rate_s={rate_s}"
        )));
    }
    let mut ptable = init_mode3_ptable(rate_i, rate_s);

    let mut pos = 2usize;
    let mut chs = Vec::with_capacity(channels);
    for _ in 0..channels {
        chs.push(Mode3ChannelState {
            filter1: i32::from(data[pos]) << (PRECISION - 8),
            filter2: i32::from(data[pos + 1]) << (PRECISION - 8),
            filter3: i32::from(data[pos + 2]) << (PRECISION - 8),
            filter4: i32::from(data[pos + 3]) << (PRECISION - 8),
            filter5: i32::from(data[pos + 4]) << (PRECISION - 8),
            factor: i32::from(i16::from_le_bytes([data[pos + 5], data[pos + 6]])),
            ..Mode3ChannelState::default()
        });
        pos += 7;
    }

    let mut value = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
    pos += 4;
    let mut low = 0u32;
    let mut high = 0xFFFF_FFFFu32;
    let out_bytes = checked_dsd_output_len(byte_frames, channels, "mode 0x03")?;
    let mut out = Vec::with_capacity(out_bytes);

    for _ in 0..byte_frames {
        for sp in &mut chs {
            sp.value = sp
                .filter1
                .wrapping_sub(sp.filter5)
                .wrapping_add((sp.filter6.wrapping_mul(sp.factor)) >> 2);
        }

        for _ in 0..8 {
            for sp in &mut chs {
                let idx = ((sp.value >> (PRECISION - PRECISION_USE)) & 0xFF) as usize;
                let prob = (ptable[idx] >> 16) as u32;
                let split = low.wrapping_add(((high.wrapping_sub(low)) >> 8).wrapping_mul(prob));

                if value <= split {
                    high = split;
                    ptable[idx] += (UP - ptable[idx]) >> DECAY;
                    sp.filter0 = -1;
                } else {
                    low = split.wrapping_add(1);
                    ptable[idx] += (DOWN - ptable[idx]) >> DECAY;
                    sp.filter0 = 0;
                }

                while ((low ^ high) & 0xFF00_0000) == 0 {
                    let nb = if pos < data.len() {
                        let b = data[pos];
                        pos += 1;
                        u32::from(b)
                    } else {
                        0
                    };
                    value = (value << 8) | nb;
                    high = (high << 8) | 0xFF;
                    low <<= 8;
                }

                sp.value = sp.value.wrapping_add(sp.filter6.wrapping_mul(8));
                sp.byte = (sp.byte << 1) | ((sp.filter0 & 1) as u8);
                let s1 = ((sp.value ^ sp.filter0) >> 31) | 1;
                let s2 = (sp.value ^ sp.value.wrapping_sub(sp.filter6.wrapping_mul(16))) >> 31;
                sp.factor = sp.factor.wrapping_add(s1 & s2);
                sp.filter1 += ((sp.filter0 & VALUE_ONE) - sp.filter1) >> 6;
                sp.filter2 += ((sp.filter0 & VALUE_ONE) - sp.filter2) >> 4;
                sp.filter3 += (sp.filter2 - sp.filter3) >> 4;
                sp.filter4 += (sp.filter3 - sp.filter4) >> 4;
                sp.value = (sp.filter4 - sp.filter5) >> 4;
                sp.filter5 += sp.value;
                sp.filter6 += (sp.value - sp.filter6) >> 3;
                sp.value = sp
                    .filter1
                    .wrapping_sub(sp.filter5)
                    .wrapping_add((sp.filter6.wrapping_mul(sp.factor)) >> 2);
            }
        }

        for sp in &mut chs {
            out.push(sp.byte);
            sp.factor -= (sp.factor + 512) >> 10;
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::encoder::wavpack_dsd_enc::wavpack_dsd_crc;

    fn temp_wv_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("rv_codec_wv_test_{tag}_{nanos}.wv"))
    }

    fn wrap_wvpk_block(
        sample_rate_hz: u32,
        channels: u16,
        byte_frames: u32,
        total_byte_frames: u32,
        block_index: u32,
        dsd_payload: &[u8],
        crc: u32,
    ) -> Vec<u8> {
        let byte_rate = sample_rate_hz / 8;
        let sr_bytes = byte_rate.to_le_bytes();
        let mut sub = Vec::new();
        // ID_SAMPLE_RATE (0x27)
        sub.push(ID_SAMPLE_RATE);
        sub.push(2);
        sub.extend_from_slice(&sr_bytes);
        // ID_DSD_DATA (0x0e)
        let is_odd = dsd_payload.len() % 2 == 1;
        let words = dsd_payload.len().div_ceil(2);
        let odd_flag = if is_odd { 0x40 } else { 0 };
        if words <= 255 {
            sub.push(ID_DSD_DATA | odd_flag);
            sub.push(words as u8);
        } else {
            sub.push(ID_DSD_DATA | odd_flag | 0x80);
            let wle = (words as u32).to_le_bytes();
            sub.extend_from_slice(&wle[..3]);
        }
        sub.extend_from_slice(dsd_payload);
        if is_odd {
            sub.push(0);
        }

        let flags = WV_DSD_FLAG
            | (0x0F << 23)
            | WV_INITIAL_BLOCK
            | WV_FINAL_BLOCK
            | if channels == 1 { WV_MONO_FLAG } else { 0 };
        let ck_size = (24 + sub.len()) as u32;
        let mut blk = Vec::with_capacity(32 + sub.len());
        blk.extend_from_slice(b"wvpk");
        blk.extend_from_slice(&ck_size.to_le_bytes());
        blk.extend_from_slice(&0x0410u16.to_le_bytes());
        blk.push(0);
        blk.push(0);
        blk.extend_from_slice(&total_byte_frames.to_le_bytes());
        blk.extend_from_slice(&block_index.to_le_bytes());
        blk.extend_from_slice(&byte_frames.to_le_bytes());
        blk.extend_from_slice(&flags.to_le_bytes());
        blk.extend_from_slice(&crc.to_le_bytes());
        blk.extend_from_slice(&sub);
        blk
    }

    #[test]
    fn probe_wavpack_dsd_returns_none_for_pcm_and_detects_dsd_flag() {
        let pcm_path = temp_wv_path("pcm_only");
        let mut pcm_blk = vec![0u8; 40];
        pcm_blk[0..4].copy_from_slice(b"wvpk");
        pcm_blk[4..8].copy_from_slice(&32u32.to_le_bytes());
        pcm_blk[8..10].copy_from_slice(&0x0410u16.to_le_bytes());
        pcm_blk[12..16].copy_from_slice(&100u32.to_le_bytes());
        pcm_blk[20..24].copy_from_slice(&100u32.to_le_bytes());
        pcm_blk[24..28].copy_from_slice(&(0x1800u32 | (9 << 23)).to_le_bytes()); // PCM 44.1k
        fs::write(&pcm_path, &pcm_blk).expect("write pcm wv");
        assert_eq!(probe_wavpack_dsd_header(&pcm_path).expect("probe"), None);
        let _ = fs::remove_file(&pcm_path);

        let dsd_path = temp_wv_path("dsd_mode0");
        let raw_dsd = vec![0x69, 0x96, 0x55, 0xAA, 0x33, 0xCC, 0x0F, 0xF0];
        let mut payload = vec![0, 0x00]; // rate_shift=0, mode=0x00
        payload.extend_from_slice(&raw_dsd);
        let wv = wrap_wvpk_block(2_822_400, 2, 4, 4, 0, &payload, wavpack_dsd_crc(&raw_dsd));
        fs::write(&dsd_path, &wv).expect("write dsd wv");

        let info = probe_wavpack_dsd_header(&dsd_path)
            .expect("probe dsd")
            .expect("must detect WV_DSD_FLAG");
        assert_eq!(info.channels, 2);
        assert_eq!(info.sample_rate_hz, 2_822_400);
        assert_eq!(info.total_byte_frames, Some(4));

        let mut dec =
            open_wavpack_dsd(&LogicalTrackSource::from_path(dsd_path.clone())).expect("open dsd");
        assert_eq!(dec.backend_id(), DecoderBackendId::PureRustDsd);
        assert_eq!(dec.total_frames(), Some(32));
        let mut buf = SampleBuffer::Dsd(Vec::new());
        assert_eq!(dec.read_chunk(&mut buf).expect("next"), 32);
        assert_eq!(buf, SampleBuffer::Dsd(raw_dsd.clone()));
        assert_eq!(dec.read_chunk(&mut buf).expect("eof"), 0);

        dec.seek_to_frame(16).expect("seek to byte-frame 2");
        assert_eq!(dec.read_chunk(&mut buf).expect("after seek"), 16);
        assert_eq!(buf, SampleBuffer::Dsd(raw_dsd[4..].to_vec()));

        let _ = fs::remove_file(&dsd_path);
    }

    #[test]
    fn wavpack_dsd_mode1_rle_and_raw_decode_bit_identically() {
        let mut raw = Vec::new();
        for i in 0..64u8 {
            raw.push(if i % 2 == 0 { 0x00 } else { 0x04 });
        }
        // Encode with mode 0x01 using max_prob=10 and RLE for zeros (only sym 0 and 4 nonzero).
        let mut payload = vec![0u8, 0x01, 0x00, 10u8]; // rate_shift=0, mode=1, hbits=0, max_prob=10
        // sym 0: 10, syms 1..3: 3 zeros (10+3=13), sym 4: 10, syms 5..255: 251 zeros (10+200=210, 10+51=61)
        payload.extend_from_slice(&[10, 13, 10, 210, 61]);

        let mut low = 0u32;
        let mut high = 0xFFFF_FFFFu32;
        for &b in &raw {
            let mult = (high - low) / 20;
            let cum = if b == 0 { 0 } else { 10 };
            low = low.wrapping_add(cum * mult);
            high = low.wrapping_add(10 * mult).wrapping_sub(1);
            while (low >> 24) == (high >> 24) {
                payload.push((high >> 24) as u8);
                low <<= 8;
                high = (high << 8) | 0xFF;
            }
        }
        payload.extend_from_slice(&low.to_be_bytes());

        let path = temp_wv_path("mode1_rle");
        let wv = wrap_wvpk_block(2_822_400, 2, 32, 32, 0, &payload, wavpack_dsd_crc(&raw));
        fs::write(&path, &wv).expect("write mode1 rle");

        let mut dec = open_wavpack_dsd(&LogicalTrackSource::from_path(path.clone())).expect("open");
        let mut buf = SampleBuffer::Dsd(Vec::new());
        assert_eq!(dec.read_chunk(&mut buf).expect("next"), 256);
        assert_eq!(buf, SampleBuffer::Dsd(raw));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn wavpack_dsd_mode3_decodes_dsd_stereo_wv_matching_md5() {
        use md5::{Digest, Md5};

        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../taglib/tests/data/dsd_stereo.wv");
        if !fixture.exists() {
            return;
        }
        let info = probe_wavpack_dsd_header(&fixture)
            .expect("probe")
            .expect("dsd_stereo.wv must report WV_DSD_FLAG");
        assert_eq!(info.channels, 2);
        assert_eq!(info.total_byte_frames, Some(70_560));

        let mut dec = open_wavpack_dsd(&LogicalTrackSource::from_path(fixture)).expect("open");
        assert_eq!(dec.backend_id(), DecoderBackendId::PureRustDsd);
        assert_eq!(dec.total_frames(), Some(70_560 * 8));

        let mut buf = SampleBuffer::Dsd(Vec::new());
        let mut hasher = Md5::new();
        let mut total_bytes = 0usize;
        while dec.read_chunk(&mut buf).expect("decode") > 0 {
            let SampleBuffer::Dsd(bytes) = &buf else {
                panic!("expected SampleBuffer::Dsd");
            };
            hasher.update(bytes);
            total_bytes += bytes.len();
        }
        assert_eq!(total_bytes, 70_560 * 2);
        let digest: [u8; 16] = hasher.finalize().into();
        assert_eq!(
            digest,
            [
                0x22, 0xfd, 0xd3, 0xed, 0x14, 0xac, 0x5b, 0xe0, 0xd7, 0xc0, 0x28, 0x35, 0xe2, 0xd1,
                0x66, 0xb5
            ]
        );
    }

    #[test]
    fn wavpack_dsd_rejects_truncated_and_corrupt_headers() {
        let dir = tempfile::tempdir().unwrap();
        for (idx, bytes) in [
            vec![],
            b"wvpk\x00\x00\x00\x00".to_vec(),
            b"RIFF\x24\x00\x00\x00WAVEfmt ".to_vec(),
        ]
        .into_iter()
        .enumerate()
        {
            let p = dir.path().join(format!("corrupt_{idx}.wv"));
            fs::write(&p, &bytes).unwrap();
            assert!(probe_wavpack_dsd_header(&p).unwrap().is_none() || bytes.starts_with(b"wvpk"));
            assert!(open_wavpack_dsd(&LogicalTrackSource::from_path(&p)).is_err());
        }
    }

    #[test]
    fn wavpack_dsd_rejects_oom_block_samples_and_ck_size_overflow() {
        let dir = tempfile::tempdir().unwrap();

        // 1) ck_size = u32::MAX must not overflow or allocate.
        let mut ck_max =
            wrap_wvpk_block(2_822_400, 2, 4, 4, 0, &[0, 0x00, 0, 0, 0, 0, 0, 0, 0, 0], 0);
        ck_max[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        let p_ck = dir.path().join("ck_max.wv");
        fs::write(&p_ck, &ck_max).unwrap();
        assert!(open_wavpack_dsd(&LogicalTrackSource::from_path(&p_ck)).is_err());

        // 2) block_samples = u32::MAX in file header must be rejected before decoding/allocating.
        let payload_m3 = [
            0_u8, 0x03, 6, 20, 0x80, 0x80, 0x80, 0x80, 0x80, 0, 0, 0x80, 0x80, 0x80, 0x80, 0x80, 0,
            0, 0, 0, 0, 0,
        ];
        let bs_max = wrap_wvpk_block(2_822_400, 2, u32::MAX, u32::MAX, 0, &payload_m3, 0);
        let p_bs = dir.path().join("bs_max.wv");
        fs::write(&p_bs, &bs_max).unwrap();
        let err = open_wavpack_dsd(&LogicalTrackSource::from_path(&p_bs))
            .err()
            .expect("block_samples = u32::MAX must fail cleanly");
        assert_eq!(err.code, crate::CodecErrorCode::Corrupt);

        // 3) Direct mode 0x01 and mode 0x03 decoders reject u32::MAX byte_frames cleanly.
        let payload_m1 = [0x00_u8, 1, 1, 255, 0, 0, 0, 0];
        assert!(decode_dsd_mode1(&payload_m1, u32::MAX as usize, 2).is_err());
        assert!(decode_dsd_mode3(&payload_m3[2..], u32::MAX as usize, 2).is_err());
    }
}
