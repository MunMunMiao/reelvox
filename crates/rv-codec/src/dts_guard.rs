//! Safety sniffer for DTS-in-WAV and IEC-61937 S/PDIF bitstreams masquerading as PCM WAVs.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// Maximum leading digital silence (`0x00` CD pre-gap bytes) skipped at the start of `data`.
const MAX_LEADING_SILENCE_BYTES: usize = 256 * 1024;
/// Window scanned after leading silence for DTS or IEC-61937 sync headers.
const SCAN_WINDOW_BYTES: usize = 16 * 1024;
/// Extra lookahead beyond `SCAN_WINDOW_BYTES` so a frame near the end of the scan window
/// can still verify its consecutive sync header at `pos + stride`.
const MAX_FRAME_LOOKAHEAD_BYTES: usize = 26 * 1024;
/// Minimum valid DTS core frame size (`FSIZE + 1 >= 96` bytes).
const MIN_DTS_FRAME_BYTES: usize = 96;
/// Minimum valid `NBLKS` field (`NBLKS + 1 >= 6` blocks of 32 PCM samples).
const MIN_DTS_NBLKS: u16 = 5;

/// Sony Wave64 GUIDs (little-endian mixed-endian header format).
const W64_RIFF_GUID: [u8; 16] = [
    0x72, 0x69, 0x66, 0x66, 0x2E, 0x91, 0xCF, 0x11, 0xA5, 0xD6, 0x28, 0xDB, 0x04, 0xC1, 0x00, 0x00,
];
const W64_WAVE_GUID: [u8; 16] = [
    0x77, 0x61, 0x76, 0x65, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
];
const W64_DATA_GUID: [u8; 16] = [
    0x64, 0x61, 0x74, 0x61, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
];

/// Wrapped non-PCM bitstream detected inside a WAV/RF64/W64 container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavBitstreamKind {
    DtsRaw,
    Iec61937Spdif,
}

impl WavBitstreamKind {
    /// Returns the FFmpeg input demuxer name (`-f <name>`) for this bitstream.
    pub const fn ffmpeg_demuxer(self) -> &'static str {
        match self {
            Self::DtsRaw => "dts",
            Self::Iec61937Spdif => "spdif",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DtsPacking {
    Be16,
    Le16,
    Be14,
    Le14,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct DataSlice {
    pub(crate) offset: u64,
    pub(crate) len: u64,
}

/// Sniffs a WAV / RF64 / BW64 / W64 file's `data` chunk for wrapped DTS or IEC-61937 S/PDIF
/// bitstreams so they are routed to FFmpeg (`-f dts` / `-f spdif`) instead of blasted as
/// full-scale white noise through a PCM decoder.
pub fn sniff_wrapped_bitstream_in_wav(path: &Path) -> io::Result<Option<WavBitstreamKind>> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len < 12 {
        return Ok(None);
    }

    let Some(data) = locate_wav_data_chunk(&mut file, file_len)? else {
        return Ok(None);
    };
    if data.len < 12 {
        return Ok(None);
    }

    let Some((nonzero_offset, first_byte)) = find_first_nonzero(&mut file, data)? else {
        return Ok(None);
    };
    let remaining = data.len.saturating_sub(nonzero_offset - data.offset);
    let to_read = remaining.min((SCAN_WINDOW_BYTES + MAX_FRAME_LOOKAHEAD_BYTES) as u64) as usize;
    if to_read < 12 {
        return Ok(None);
    }

    let mut buf = vec![0_u8; to_read];
    buf[0] = first_byte;
    let mut filled = 1_usize;
    while filled < to_read {
        let n = file.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);

    Ok(scan_bitstream_window(&buf))
}

fn locate_wav_data_chunk(file: &mut File, file_len: u64) -> io::Result<Option<DataSlice>> {
    let mut header = [0_u8; 16];
    let head_read = read_up_to(file, &mut header)?;
    if head_read < 12 {
        return Ok(None);
    }

    if matches!(&header[0..4], b"RIFF" | b"RF64" | b"BW64") && &header[8..12] == b"WAVE" {
        return locate_riff_data_chunk(file, file_len);
    }

    if head_read == 16 && header == W64_RIFF_GUID {
        return locate_w64_data_chunk(file, file_len);
    }

    Ok(None)
}

fn locate_riff_data_chunk(file: &mut File, file_len: u64) -> io::Result<Option<DataSlice>> {
    file.seek(SeekFrom::Start(12))?;
    let mut pos = 12_u64;
    let mut ds64_data_size: Option<u64> = None;
    let mut ds64_table: Vec<([u8; 4], u64)> = Vec::new();
    let mut chunk_hdr = [0_u8; 8];

    while pos + 8 <= file_len {
        if !read_exact_or_eof(file, &mut chunk_hdr)? {
            break;
        }
        let id: [u8; 4] = [chunk_hdr[0], chunk_hdr[1], chunk_hdr[2], chunk_hdr[3]];
        let raw_size = u32::from_le_bytes([chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]]);
        let payload_offset = pos + 8;

        if &id == b"ds64" && raw_size >= 28 {
            let to_read = u64::from(raw_size).min(file_len - payload_offset).min(4096) as usize;
            let mut ds64_buf = vec![0_u8; to_read];
            if read_exact_or_eof(file, &mut ds64_buf)? && ds64_buf.len() >= 28 {
                let data_sz = u64::from_le_bytes([
                    ds64_buf[8],
                    ds64_buf[9],
                    ds64_buf[10],
                    ds64_buf[11],
                    ds64_buf[12],
                    ds64_buf[13],
                    ds64_buf[14],
                    ds64_buf[15],
                ]);
                ds64_data_size = Some(data_sz);
                let table_len =
                    u32::from_le_bytes([ds64_buf[24], ds64_buf[25], ds64_buf[26], ds64_buf[27]]);
                let mut tpos = 28_usize;
                for _ in 0..table_len {
                    if tpos + 12 > ds64_buf.len() {
                        break;
                    }
                    let cid = [
                        ds64_buf[tpos],
                        ds64_buf[tpos + 1],
                        ds64_buf[tpos + 2],
                        ds64_buf[tpos + 3],
                    ];
                    let csz = u64::from_le_bytes([
                        ds64_buf[tpos + 4],
                        ds64_buf[tpos + 5],
                        ds64_buf[tpos + 6],
                        ds64_buf[tpos + 7],
                        ds64_buf[tpos + 8],
                        ds64_buf[tpos + 9],
                        ds64_buf[tpos + 10],
                        ds64_buf[tpos + 11],
                    ]);
                    ds64_table.push((cid, csz));
                    tpos += 12;
                }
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

        if &id == b"data" {
            let clamped = chunk_size.min(file_len.saturating_sub(payload_offset));
            return Ok(Some(DataSlice {
                offset: payload_offset,
                len: clamped,
            }));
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

    Ok(None)
}

fn locate_w64_data_chunk(file: &mut File, file_len: u64) -> io::Result<Option<DataSlice>> {
    if file_len < 40 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(24))?;
    let mut wave_guid = [0_u8; 16];
    if !read_exact_or_eof(file, &mut wave_guid)? || wave_guid != W64_WAVE_GUID {
        return Ok(None);
    }

    let mut pos = 40_u64;
    let mut chunk_hdr = [0_u8; 24];
    while pos + 24 <= file_len {
        if !read_exact_or_eof(file, &mut chunk_hdr)? {
            break;
        }
        let mut guid = [0_u8; 16];
        guid.copy_from_slice(&chunk_hdr[0..16]);
        let total_size = u64::from_le_bytes([
            chunk_hdr[16],
            chunk_hdr[17],
            chunk_hdr[18],
            chunk_hdr[19],
            chunk_hdr[20],
            chunk_hdr[21],
            chunk_hdr[22],
            chunk_hdr[23],
        ]);
        if total_size < 24 {
            break;
        }
        let payload_offset = pos + 24;
        if guid == W64_DATA_GUID {
            let payload_len = total_size
                .saturating_sub(24)
                .min(file_len.saturating_sub(payload_offset));
            return Ok(Some(DataSlice {
                offset: payload_offset,
                len: payload_len,
            }));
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

    Ok(None)
}

fn find_first_nonzero(file: &mut File, data: DataSlice) -> io::Result<Option<(u64, u8)>> {
    file.seek(SeekFrom::Start(data.offset))?;
    let max_skip = usize::try_from(data.len.min(MAX_LEADING_SILENCE_BYTES as u64))
        .unwrap_or(MAX_LEADING_SILENCE_BYTES);
    let mut scratch = [0_u8; 16 * 1024];
    let mut scanned = 0_usize;

    while scanned < max_skip {
        let want = (max_skip - scanned).min(scratch.len());
        let n = file.read(&mut scratch[..want])?;
        if n == 0 {
            return Ok(None);
        }
        if let Some(rel) = scratch[..n].iter().position(|&b| b != 0) {
            let abs_pos = data.offset + (scanned + rel) as u64;
            file.seek(SeekFrom::Start(abs_pos + 1))?;
            return Ok(Some((abs_pos, scratch[rel])));
        }
        scanned += n;
    }

    // Reached `MAX_LEADING_SILENCE_BYTES` of zeros without finding non-zero data; read one byte
    // at the boundary so the caller can scan up to 16 KiB starting right after the skip limit.
    if u64::from(max_skip as u32) < data.len {
        let mut first = [0_u8; 1];
        if file.read(&mut first)? == 1 {
            return Ok(Some((data.offset + max_skip as u64, first[0])));
        }
    }
    Ok(None)
}

fn scan_bitstream_window(buf: &[u8]) -> Option<WavBitstreamKind> {
    let scan_end = buf.len().min(SCAN_WINDOW_BYTES);
    for pos in 0..scan_end {
        if let Some((packing, stride)) = parse_dts_header_at(&buf[pos..]) {
            let next_pos = pos + stride;
            if next_pos < buf.len()
                && let Some((next_packing, _)) = parse_dts_header_at(&buf[next_pos..])
                && next_packing == packing
            {
                return Some(WavBitstreamKind::DtsRaw);
            }
        }
        if let Some(kind) = match_iec61937_burst_pair(buf, pos) {
            return Some(kind);
        }
    }
    None
}

fn match_dts_packing(bytes: &[u8]) -> Option<DtsPacking> {
    if bytes.len() < 6 {
        return None;
    }
    if bytes[0..4] == [0x7F, 0xFE, 0x80, 0x01] {
        return Some(DtsPacking::Be16);
    }
    if bytes[0..4] == [0xFE, 0x7F, 0x01, 0x80] {
        return Some(DtsPacking::Le16);
    }
    if bytes[0..4] == [0x1F, 0xFF, 0xE8, 0x00]
        && (u16::from_be_bytes([bytes[4], bytes[5]]) >> 4) == 0x07F
    {
        return Some(DtsPacking::Be14);
    }
    if bytes[0..4] == [0xFF, 0x1F, 0x00, 0xE8]
        && (u16::from_le_bytes([bytes[4], bytes[5]]) >> 4) == 0x07F
    {
        return Some(DtsPacking::Le14);
    }
    None
}

/// Parses a DTS core frame header at `bytes[0..]` and returns `(packing, frame_byte_stride)`.
fn parse_dts_header_at(bytes: &[u8]) -> Option<(DtsPacking, usize)> {
    let packing = match_dts_packing(bytes)?;
    let (nblks, fsize) = match packing {
        DtsPacking::Be16 | DtsPacking::Le16 => {
            if bytes.len() < 10 {
                return None;
            }
            let mut normalized = [0_u8; 10];
            if packing == DtsPacking::Be16 {
                normalized.copy_from_slice(&bytes[..10]);
            } else {
                for i in 0..5 {
                    normalized[2 * i] = bytes[2 * i + 1];
                    normalized[2 * i + 1] = bytes[2 * i];
                }
            }
            let bits = u64::from_be_bytes([
                normalized[4],
                normalized[5],
                normalized[6],
                normalized[7],
                normalized[8],
                normalized[9],
                0,
                0,
            ]);
            // After 32-bit sync: FTYPE(1) | SHORT(5) | CPF(1) | NBLKS(7) | FSIZE(14)
            let nblks = ((bits >> 50) & 0x7F) as u16;
            let fsize = ((bits >> 36) & 0x3FFF) as usize;
            (nblks, fsize)
        }
        DtsPacking::Be14 | DtsPacking::Le14 => {
            if bytes.len() < 10 {
                return None;
            }
            let read_word = |idx: usize| -> u16 {
                let b0 = bytes[2 * idx];
                let b1 = bytes[2 * idx + 1];
                if packing == DtsPacking::Be14 {
                    u16::from_be_bytes([b0, b1]) & 0x3FFF
                } else {
                    u16::from_le_bytes([b0, b1]) & 0x3FFF
                }
            };
            // 5 * 14 = 70 bits total.
            // Sync is 32 bits (w0: 14, w1: 14, w2 top 4).
            // Remaining in w2 (10 bits): FTYPE(1) | SHORT(5) | CPF(1) | NBLKS_HI(3).
            // w3 (14 bits): NBLKS_LO(4) | FSIZE_HI(10).
            // w4 (14 bits): FSIZE_LO(4) | AMODE(6) | SFREQ(4).
            let w2 = u32::from(read_word(2));
            let w3 = u32::from(read_word(3));
            let w4 = u32::from(read_word(4));
            let nblks = (((w2 & 0x7) << 4) | ((w3 >> 10) & 0xF)) as u16;
            let fsize = (((w3 & 0x3FF) << 4) | ((w4 >> 10) & 0xF)) as usize;
            (nblks, fsize)
        }
    };

    let base_bytes = fsize + 1;
    if nblks < MIN_DTS_NBLKS || base_bytes < MIN_DTS_FRAME_BYTES {
        return None;
    }

    let stride = match packing {
        DtsPacking::Be16 | DtsPacking::Le16 => base_bytes,
        DtsPacking::Be14 | DtsPacking::Le14 => base_bytes.saturating_mul(4).div_ceil(7) * 2,
    };

    Some((packing, stride))
}

fn match_iec61937_burst_pair(buf: &[u8], pos: usize) -> Option<WavBitstreamKind> {
    if pos + 8 > buf.len() {
        return None;
    }
    let slice = &buf[pos..];
    let (le, pc, pd) = if slice[0..4] == [0x72, 0xF8, 0x1F, 0x4E] {
        (
            true,
            u16::from_le_bytes([slice[4], slice[5]]),
            u16::from_le_bytes([slice[6], slice[7]]),
        )
    } else if slice[0..4] == [0xF8, 0x72, 0x4E, 0x1F] {
        (
            false,
            u16::from_be_bytes([slice[4], slice[5]]),
            u16::from_be_bytes([slice[6], slice[7]]),
        )
    } else {
        return None;
    };

    let expected_sync = if le {
        [0x72, 0xF8, 0x1F, 0x4E]
    } else {
        [0xF8, 0x72, 0x4E, 0x1F]
    };

    let data_type = pc & 0x1F;
    let mut candidate_strides = [0_usize; 7];
    let mut count = 0_usize;
    let mut push_stride = |s: usize| {
        if s >= 8 && !candidate_strides[..count].contains(&s) && count < candidate_strides.len() {
            candidate_strides[count] = s;
            count += 1;
        }
    };

    match data_type {
        1 => push_stride(6144),    // AC-3
        11 => push_stride(2048),   // DTS Type I
        12 => push_stride(4096),   // DTS Type II
        13 => push_stride(8192),   // DTS Type III
        21 => push_stride(24_576), // E-AC-3
        _ => {
            for s in [2048, 4096, 6144, 8192] {
                push_stride(s);
            }
        }
    }
    if pd > 0 {
        let payload_words = usize::from(pd).div_ceil(16) * 2;
        push_stride(8 + payload_words);
        let payload_iec_frames = (usize::from(pd).div_ceil(8) + 3) & !3;
        push_stride(8 + payload_iec_frames);
    }

    for &stride in &candidate_strides[..count] {
        let next_pos = pos + stride;
        if next_pos + 8 <= buf.len() && buf[next_pos..next_pos + 4] == expected_sync {
            return Some(WavBitstreamKind::Iec61937Spdif);
        }
    }
    None
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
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

fn read_exact_or_eof(file: &mut File, buf: &mut [u8]) -> io::Result<bool> {
    let n = read_up_to(file, buf)?;
    Ok(n == buf.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn build_wav(pcm_data: &[u8]) -> Vec<u8> {
        let data_len = u32::try_from(pcm_data.len()).expect("wav data fits u32");
        let mut wav = Vec::with_capacity(44 + pcm_data.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2_u16.to_le_bytes()); // 2 ch
        wav.extend_from_slice(&44_100_u32.to_le_bytes());
        wav.extend_from_slice(&(44_100_u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(pcm_data);
        wav
    }

    fn write_dts14_le_frame(buf: &mut [u8], fsize_field: u16, nblks_field: u16) {
        assert!(buf.len() >= 10);
        // 14-bit words for 0x7FFE8001 + FTYPE(1) + SHORT(31) + CPF(0) + NBLKS(7) + FSIZE(14)
        let w0: u16 = 0x1FFF;
        let w1: u16 = 0xE800; // sign-extended 14-bit 0x2800 -> 0xE800
        let w2: u16 = 0x07F0 | ((nblks_field >> 4) & 0x7);
        let w3: u16 = ((nblks_field & 0xF) << 10) | ((fsize_field >> 4) & 0x3FF);
        let w4: u16 = ((fsize_field & 0xF) << 10) | (2 << 4) | 3; // AMODE=2 (L+R), SFREQ=3 (44.1k)
        buf[0..2].copy_from_slice(&w0.to_le_bytes());
        buf[2..4].copy_from_slice(&w1.to_le_bytes());
        buf[4..6].copy_from_slice(&w2.to_le_bytes());
        buf[6..8].copy_from_slice(&w3.to_le_bytes());
        buf[8..10].copy_from_slice(&w4.to_le_bytes());
    }

    #[test]
    fn skips_32kib_pregap_silence_and_detects_14bit_le_dts() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("dts_cd.wav");

        // 4096-byte DTS-CD frames -> base_bytes = 3584 -> FSIZE = 3583
        let frame_stride = 4096_usize;
        let fsize = 3583_u16;
        let nblks = 31_u16; // 32 blocks * 32 samples = 1024 samples
        let pregap = 32 * 1024;
        let mut data = vec![0_u8; pregap + 3 * frame_stride];
        for i in 0..3 {
            let start = pregap + i * frame_stride;
            write_dts14_le_frame(&mut data[start..start + frame_stride], fsize, nblks);
        }
        fs::write(&path, build_wav(&data)).unwrap();

        let detected = sniff_wrapped_bitstream_in_wav(&path).unwrap();
        assert_eq!(detected, Some(WavBitstreamKind::DtsRaw));
    }

    #[test]
    fn detects_16bit_be_dts_with_consistent_fsize_stride() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("dts_16be.wav");

        let frame_stride = 2048_usize;
        let fsize = (frame_stride - 1) as u64;
        let nblks = 31_u64;
        let mut data = vec![0_u8; 3 * frame_stride];
        for i in 0..3 {
            let off = i * frame_stride;
            data[off..off + 4].copy_from_slice(&[0x7F, 0xFE, 0x80, 0x01]);
            // FTYPE(1)=1, SHORT(5)=31, CPF(1)=0, NBLKS(7)=31, FSIZE(14)=2047
            let hdr_bits: u64 = (1 << 63) | (31 << 58) | (nblks << 50) | (fsize << 36);
            data[off + 4..off + 10].copy_from_slice(&hdr_bits.to_be_bytes()[0..6]);
        }
        fs::write(&path, build_wav(&data)).unwrap();

        assert_eq!(
            sniff_wrapped_bitstream_in_wav(&path).unwrap(),
            Some(WavBitstreamKind::DtsRaw)
        );
    }

    #[test]
    fn detects_iec61937_spdif_preamble() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("spdif_ac3.wav");

        let burst_stride = 6144_usize; // AC-3 IEC-61937 repetition period
        let mut data = vec![0_u8; 2 * burst_stride];
        for i in 0..2 {
            let off = i * burst_stride;
            data[off..off + 4].copy_from_slice(&[0x72, 0xF8, 0x1F, 0x4E]);
            data[off + 4..off + 6].copy_from_slice(&0x0001_u16.to_le_bytes()); // Pc = AC-3
            data[off + 6..off + 8].copy_from_slice(&(1536_u16 * 8).to_le_bytes()); // Pd in bits
        }
        fs::write(&path, build_wav(&data)).unwrap();

        assert_eq!(
            sniff_wrapped_bitstream_in_wav(&path).unwrap(),
            Some(WavBitstreamKind::Iec61937Spdif)
        );
    }

    #[test]
    fn loud_pcm_sine_with_isolated_4byte_magic_collision_returns_none() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("loud_sine_collision.wav");

        let frames = 44_100_usize / 2;
        let mut data = Vec::with_capacity(frames * 4);
        for f in 0..frames {
            let sample = ((f as f64 / 44_100.0) * 1000.0 * std::f64::consts::TAU).sin();
            let val = (sample * 30_000.0).round() as i16;
            data.extend_from_slice(&val.to_le_bytes());
            data.extend_from_slice(&val.to_le_bytes());
        }
        // Inject an isolated 14-bit LE DTS magic sequence mid-stream without a matching 2nd frame.
        let inject = 4096;
        write_dts14_le_frame(&mut data[inject..inject + 16], 3583, 31);
        // Also inject an isolated IEC-61937 Pa/Pb sequence elsewhere with no second burst.
        data[8192..8196].copy_from_slice(&[0x72, 0xF8, 0x1F, 0x4E]);

        fs::write(&path, build_wav(&data)).unwrap();

        assert_eq!(sniff_wrapped_bitstream_in_wav(&path).unwrap(), None);
    }

    #[test]
    fn detects_14bit_be_and_16bit_le_dts_across_rf64_and_w64_and_256kib_boundary() {
        let dir = TempDir::new().unwrap();

        // 1. 14-bit BE DTS in RF64 WAV with ds64 64-bit size
        let rf64_path = dir.path().join("dts14_be.rf64");
        let frame_stride_14 = 4096_usize;
        let fsize_14 = 3583_u16;
        let nblks = 31_u16;
        let mut dts_be14 = vec![0_u8; 2 * frame_stride_14];
        for i in 0..2 {
            let off = i * frame_stride_14;
            let w0: u16 = 0x1FFF;
            let w1: u16 = 0xE800;
            let w2: u16 = 0x07F0 | ((nblks >> 4) & 0x7);
            let w3: u16 = ((nblks & 0xF) << 10) | ((fsize_14 >> 4) & 0x3FF);
            let w4: u16 = ((fsize_14 & 0xF) << 10) | (2 << 4) | 3;
            dts_be14[off..off + 2].copy_from_slice(&w0.to_be_bytes());
            dts_be14[off + 2..off + 4].copy_from_slice(&w1.to_be_bytes());
            dts_be14[off + 4..off + 6].copy_from_slice(&w2.to_be_bytes());
            dts_be14[off + 6..off + 8].copy_from_slice(&w3.to_be_bytes());
            dts_be14[off + 8..off + 10].copy_from_slice(&w4.to_be_bytes());
        }
        let mut rf64 = Vec::new();
        rf64.extend_from_slice(b"RF64");
        rf64.extend_from_slice(&u32::MAX.to_le_bytes());
        rf64.extend_from_slice(b"WAVEds64");
        rf64.extend_from_slice(&28_u32.to_le_bytes());
        rf64.extend_from_slice(&(100 + dts_be14.len() as u64).to_le_bytes());
        rf64.extend_from_slice(&(dts_be14.len() as u64).to_le_bytes());
        rf64.extend_from_slice(&2048_u64.to_le_bytes());
        rf64.extend_from_slice(&0_u32.to_le_bytes());
        rf64.extend_from_slice(b"data");
        rf64.extend_from_slice(&u32::MAX.to_le_bytes());
        rf64.extend_from_slice(&dts_be14);
        fs::write(&rf64_path, rf64).unwrap();
        assert_eq!(
            sniff_wrapped_bitstream_in_wav(&rf64_path).unwrap(),
            Some(WavBitstreamKind::DtsRaw)
        );

        // 2. 16-bit LE DTS in Sony W64
        let w64_path = dir.path().join("dts16_le.w64");
        let stride_16 = 2048_usize;
        let fsize_16 = (stride_16 - 1) as u64;
        let mut dts_le16 = vec![0_u8; 2 * stride_16];
        for i in 0..2 {
            let off = i * stride_16;
            dts_le16[off..off + 4].copy_from_slice(&[0xFE, 0x7F, 0x01, 0x80]);
            let hdr_bits: u64 =
                (1 << 63) | (31 << 58) | (u64::from(nblks) << 50) | (fsize_16 << 36);
            let be = hdr_bits.to_be_bytes();
            for j in 0..3 {
                dts_le16[off + 4 + 2 * j] = be[2 * j + 1];
                dts_le16[off + 4 + 2 * j + 1] = be[2 * j];
            }
        }
        let data_total = 24 + dts_le16.len() as u64;
        let mut w64 = Vec::new();
        w64.extend_from_slice(&W64_RIFF_GUID);
        w64.extend_from_slice(&(40 + data_total).to_le_bytes());
        w64.extend_from_slice(&W64_WAVE_GUID);
        w64.extend_from_slice(&W64_DATA_GUID);
        w64.extend_from_slice(&data_total.to_le_bytes());
        w64.extend_from_slice(&dts_le16);
        fs::write(&w64_path, w64).unwrap();
        assert_eq!(
            sniff_wrapped_bitstream_in_wav(&w64_path).unwrap(),
            Some(WavBitstreamKind::DtsRaw)
        );

        // 3. Exact 256 KiB pre-gap boundary: succeeds at 256 KiB, stops beyond 256 KiB + 16 KiB
        let exact_256k = dir.path().join("pregap_256k.wav");
        let mut padded_exact = vec![0_u8; MAX_LEADING_SILENCE_BYTES];
        padded_exact.extend_from_slice(&dts_le16);
        fs::write(&exact_256k, build_wav(&padded_exact)).unwrap();
        assert_eq!(
            sniff_wrapped_bitstream_in_wav(&exact_256k).unwrap(),
            Some(WavBitstreamKind::DtsRaw)
        );

        let beyond_256k = dir.path().join("pregap_beyond.wav");
        let mut padded_beyond = vec![0_u8; MAX_LEADING_SILENCE_BYTES + SCAN_WINDOW_BYTES];
        padded_beyond.extend_from_slice(&dts_le16);
        fs::write(&beyond_256k, build_wav(&padded_beyond)).unwrap();
        assert_eq!(sniff_wrapped_bitstream_in_wav(&beyond_256k).unwrap(), None);
    }
}
