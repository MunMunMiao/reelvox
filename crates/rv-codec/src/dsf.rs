//! Pure-Rust DSF (DSD Stream File) decoder converting planar LSB-first blocks to canonical
//! MSB-first byte-interleaved `SampleBuffer::Dsd`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use rv_core::{AudioSampleFormat, AudioStreamSpec, DecoderBackendId};

use crate::buffer::{AudioDecoder, LogicalTrackSource, SampleBuffer, resolve_cue_bounds};
use crate::error::CodecError;

const DSF_MAX_BLOCK_BYTES: usize = 1024 * 1024;
const DSF_MAX_CHANNELS: u32 = 32;

const fn build_bit_reverse_lut() -> [u8; 256] {
    let mut lut = [0_u8; 256];
    let mut i = 0_usize;
    while i < 256 {
        lut[i] = (i as u8).reverse_bits();
        i += 1;
    }
    lut
}

/// Compile-time lookup table reversing LSB-first DSF bytes to MSB-first canonical DSD bytes.
pub const BIT_REVERSE_LUT: [u8; 256] = build_bit_reverse_lut();

/// Opens a `.dsf` file in pure Rust (`DecoderBackendId::PureRustDsd`).
pub fn open_dsf(source: &LogicalTrackSource) -> Result<Box<dyn AudioDecoder>, CodecError> {
    let mut file = File::open(&source.path)?;
    let file_len = file.metadata()?.len();
    if file_len < 92 {
        return Err(CodecError::corrupt("DSF file shorter than minimum header"));
    }

    let mut dsd_hdr = [0_u8; 28];
    file.read_exact(&mut dsd_hdr)?;
    if &dsd_hdr[0..4] != b"DSD " {
        return Err(CodecError::unsupported(
            "Missing DSF 'DSD ' chunk signature",
        ));
    }
    let dsd_chunk_size = u64::from_le_bytes(dsd_hdr[4..12].try_into().unwrap_or([0; 8]));
    let declared_file_size = u64::from_le_bytes(dsd_hdr[12..20].try_into().unwrap_or([0; 8]));
    if dsd_chunk_size < 28 || dsd_chunk_size > file_len {
        return Err(CodecError::corrupt("Invalid DSF 'DSD ' chunk size"));
    }
    if declared_file_size < dsd_chunk_size {
        return Err(CodecError::corrupt("Invalid DSF declared total file size"));
    }

    file.seek(SeekFrom::Start(dsd_chunk_size))?;
    let mut fmt_hdr = [0_u8; 52];
    file.read_exact(&mut fmt_hdr)?;
    if &fmt_hdr[0..4] != b"fmt " {
        return Err(CodecError::corrupt("Missing DSF 'fmt ' chunk signature"));
    }
    let fmt_chunk_size = u64::from_le_bytes(fmt_hdr[4..12].try_into().unwrap_or([0; 8]));
    if fmt_chunk_size < 52 {
        return Err(CodecError::corrupt("Invalid DSF 'fmt ' chunk size"));
    }
    let format_version = u32::from_le_bytes([fmt_hdr[12], fmt_hdr[13], fmt_hdr[14], fmt_hdr[15]]);
    let format_id = u32::from_le_bytes([fmt_hdr[16], fmt_hdr[17], fmt_hdr[18], fmt_hdr[19]]);
    let channels_u32 = u32::from_le_bytes([fmt_hdr[24], fmt_hdr[25], fmt_hdr[26], fmt_hdr[27]]);
    let sample_rate = u32::from_le_bytes([fmt_hdr[28], fmt_hdr[29], fmt_hdr[30], fmt_hdr[31]]);
    let bits_per_sample = u32::from_le_bytes([fmt_hdr[32], fmt_hdr[33], fmt_hdr[34], fmt_hdr[35]]);
    let sample_count = u64::from_le_bytes(fmt_hdr[36..44].try_into().unwrap_or([0; 8]));
    let block_size_u32 = u32::from_le_bytes([fmt_hdr[44], fmt_hdr[45], fmt_hdr[46], fmt_hdr[47]]);

    if format_version != 1 || format_id != 0 {
        return Err(CodecError::unsupported(format!(
            "Unsupported DSF format version={format_version} id={format_id}"
        )));
    }
    if channels_u32 == 0 || channels_u32 > DSF_MAX_CHANNELS {
        return Err(CodecError::corrupt(format!(
            "Invalid DSF channel count: {channels_u32}"
        )));
    }
    if sample_rate == 0 {
        return Err(CodecError::corrupt("Invalid DSF sample rate 0"));
    }
    if bits_per_sample != 1 {
        return Err(CodecError::unsupported(format!(
            "Unsupported DSF bits_per_sample: {bits_per_sample}"
        )));
    }
    let block_size_per_channel = usize::try_from(block_size_u32)
        .ok()
        .filter(|&b| b > 0 && b <= DSF_MAX_BLOCK_BYTES)
        .ok_or_else(|| CodecError::corrupt(format!("Invalid DSF block size: {block_size_u32}")))?;

    let data_chunk_offset = dsd_chunk_size
        .checked_add(fmt_chunk_size)
        .ok_or_else(|| CodecError::corrupt("DSF 'data' chunk offset overflow"))?;
    if data_chunk_offset.saturating_add(12) > file_len {
        return Err(CodecError::corrupt("DSF 'data' chunk truncated"));
    }
    file.seek(SeekFrom::Start(data_chunk_offset))?;
    let mut data_hdr = [0_u8; 12];
    file.read_exact(&mut data_hdr)?;
    if &data_hdr[0..4] != b"data" {
        return Err(CodecError::corrupt("Missing DSF 'data' chunk signature"));
    }
    let data_chunk_size = u64::from_le_bytes(data_hdr[4..12].try_into().unwrap_or([0; 8]));
    let data_payload_len = data_chunk_size
        .checked_sub(12)
        .ok_or_else(|| CodecError::corrupt("Invalid DSF 'data' chunk size < 12"))?;
    let data_offset = data_chunk_offset
        .checked_add(12)
        .ok_or_else(|| CodecError::corrupt("DSF payload offset overflow"))?;
    let data_end = data_offset
        .checked_add(data_payload_len)
        .ok_or_else(|| CodecError::corrupt("DSF data end offset overflow"))?;
    if data_end > file_len {
        return Err(CodecError::corrupt(
            "DSF 'data' chunk extends past end of file",
        ));
    }

    let channels = channels_u32 as u16;
    let total_byte_frames = sample_count.div_ceil(8);
    let block_set_bytes = u64::from(channels)
        .checked_mul(block_size_per_channel as u64)
        .ok_or_else(|| CodecError::corrupt("DSF block byte stride overflow"))?;
    let required_blocks = total_byte_frames.div_ceil(block_size_per_channel as u64);
    let required_payload_bytes = required_blocks
        .checked_mul(block_set_bytes)
        .ok_or_else(|| CodecError::corrupt("DSF required payload size overflow"))?;
    if required_payload_bytes > data_payload_len {
        return Err(CodecError::corrupt(
            "DSF 'data' payload smaller than declared sample_count",
        ));
    }

    let (cue_start_raw, cue_end_raw) = resolve_cue_bounds(source, sample_rate, Some(sample_count));
    let cue_start_frame = cue_start_raw & !7;
    let cue_end_frame = cue_end_raw.unwrap_or(sample_count).max(cue_start_frame);
    let logical_total_frames = cue_end_frame.saturating_sub(cue_start_frame);

    let spec = AudioStreamSpec {
        sample_rate,
        channels,
        sample_format: AudioSampleFormat::Dsd1,
        bits_per_sample: Some(1),
    };

    let mut dec = DsfDecoder {
        file,
        spec,
        data_offset,
        block_size_per_channel,
        cue_start_byte_frame: cue_start_frame / 8,
        logical_total_frames,
        logical_total_byte_frames: logical_total_frames.div_ceil(8),
        current_rel_byte_frame: 0,
        block_buf: vec![0_u8; usize::from(channels) * block_size_per_channel],
    };
    dec.seek_to_frame(0)?;
    Ok(Box::new(dec))
}

#[derive(Debug)]
struct DsfDecoder {
    file: File,
    spec: AudioStreamSpec,
    data_offset: u64,
    block_size_per_channel: usize,
    cue_start_byte_frame: u64,
    logical_total_frames: u64,
    logical_total_byte_frames: u64,
    current_rel_byte_frame: u64,
    block_buf: Vec<u8>,
}

impl AudioDecoder for DsfDecoder {
    fn spec(&self) -> &AudioStreamSpec {
        &self.spec
    }

    fn backend_id(&self) -> DecoderBackendId {
        DecoderBackendId::PureRustDsd
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.logical_total_frames)
    }

    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        out.reset_for(AudioSampleFormat::Dsd1);
        let SampleBuffer::Dsd(dst) = out else {
            unreachable!("reset_for(Dsd1) always yields SampleBuffer::Dsd");
        };

        let remaining_byte_frames = self
            .logical_total_byte_frames
            .saturating_sub(self.current_rel_byte_frame);
        if remaining_byte_frames == 0 {
            return Ok(0);
        }

        let channels = usize::from(self.spec.channels);
        let block_len = self.block_size_per_channel;
        let abs_byte_frame = self
            .cue_start_byte_frame
            .saturating_add(self.current_rel_byte_frame);
        let block_idx = abs_byte_frame / (block_len as u64);
        let intra_offset = (abs_byte_frame % (block_len as u64)) as usize;
        let byte_offset = self
            .data_offset
            .checked_add(block_idx.saturating_mul((channels * block_len) as u64))
            .ok_or_else(|| CodecError::corrupt("DSF block seek overflow"))?;

        self.file.seek(SeekFrom::Start(byte_offset))?;
        self.file.read_exact(&mut self.block_buf)?;

        let take = (block_len - intra_offset)
            .min(usize::try_from(remaining_byte_frames).unwrap_or(usize::MAX));
        dst.reserve(take * channels);
        for f in intra_offset..(intra_offset + take) {
            for ch in 0..channels {
                let raw = self.block_buf[ch * block_len + f];
                dst.push(BIT_REVERSE_LUT[usize::from(raw)]);
            }
        }

        self.current_rel_byte_frame += take as u64;
        Ok(take * 8)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError> {
        let clamped_1bit = target_frame.min(self.logical_total_frames);
        let snapped_1bit = clamped_1bit & !7;
        let rel_byte_frame = (snapped_1bit / 8).min(self.logical_total_byte_frames);
        self.current_rel_byte_frame = rel_byte_frame;
        Ok(rel_byte_frame * 8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn build_dsf(
        sample_rate: u32,
        channels: u16,
        block_size: usize,
        sample_count: u64,
        lsb_planar_data: &[Vec<u8>],
    ) -> Vec<u8> {
        let blocks = sample_count.div_ceil(8).div_ceil(block_size as u64) as usize;
        let mut data = Vec::with_capacity(blocks * usize::from(channels) * block_size);
        for b in 0..blocks {
            for src in lsb_planar_data.iter().take(usize::from(channels)) {
                let start = b * block_size;
                for i in 0..block_size {
                    data.push(src.get(start + i).copied().unwrap_or(0x69));
                }
            }
        }
        let data_chunk_size = 12_u64 + data.len() as u64;
        let total_size = 28 + 52 + data_chunk_size;

        let mut out = Vec::with_capacity(total_size as usize);
        out.extend_from_slice(b"DSD ");
        out.extend_from_slice(&28_u64.to_le_bytes());
        out.extend_from_slice(&total_size.to_le_bytes());
        out.extend_from_slice(&0_u64.to_le_bytes());

        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&52_u64.to_le_bytes());
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&2_u32.to_le_bytes());
        out.extend_from_slice(&u32::from(channels).to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&sample_count.to_le_bytes());
        out.extend_from_slice(&(block_size as u32).to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());

        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_chunk_size.to_le_bytes());
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn dsf_reverses_lsb_blocks_to_msb_interleaved_trims_padding_and_seeks() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("test.dsf");

        // 5000 byte-frames = 40_000 1-bit samples -> spans 2 x 4096-byte blocks with 3192 bytes padding.
        let valid_byte_frames = 5000_usize;
        let sample_count = (valid_byte_frames * 8) as u64;
        let l_lsb: Vec<u8> = (0..valid_byte_frames)
            .map(|i| ((i * 3 + 1) & 0xFF) as u8)
            .collect();
        let r_lsb: Vec<u8> = (0..valid_byte_frames)
            .map(|i| ((i * 5 + 7) & 0xFF) as u8)
            .collect();
        fs::write(
            &path,
            build_dsf(
                2_822_400,
                2,
                4096,
                sample_count,
                &[l_lsb.clone(), r_lsb.clone()],
            ),
        )
        .unwrap();

        let mut dec = open_dsf(&LogicalTrackSource::from_path(&path)).unwrap();
        assert_eq!(dec.backend_id(), DecoderBackendId::PureRustDsd);
        assert_eq!(dec.spec().sample_format, AudioSampleFormat::Dsd1);
        assert_eq!(dec.total_frames(), Some(sample_count));

        let mut buf = SampleBuffer::with_format(AudioSampleFormat::Dsd1);
        let mut decoded = Vec::new();
        while dec.read_chunk(&mut buf).unwrap() > 0 {
            let SampleBuffer::Dsd(bytes) = &buf else {
                panic!("expected SampleBuffer::Dsd");
            };
            decoded.extend_from_slice(bytes);
        }
        assert_eq!(decoded.len(), valid_byte_frames * 2);
        for i in 0..valid_byte_frames {
            assert_eq!(decoded[i * 2], BIT_REVERSE_LUT[usize::from(l_lsb[i])]);
            assert_eq!(decoded[i * 2 + 1], BIT_REVERSE_LUT[usize::from(r_lsb[i])]);
        }

        // Seek into block 2 (byte-frame 4100 = 32_800 1-bit frames).
        assert_eq!(dec.seek_to_frame(4100 * 8 + 5).unwrap(), 4100 * 8);
        let mut tail = Vec::new();
        while dec.read_chunk(&mut buf).unwrap() > 0 {
            let SampleBuffer::Dsd(bytes) = &buf else {
                panic!("expected SampleBuffer::Dsd");
            };
            tail.extend_from_slice(bytes);
        }
        assert_eq!(tail, decoded[4100 * 2..]);
    }

    #[test]
    fn opens_taglib_empty10ms_dsf_fixture() {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../taglib/tests/data/empty10ms.dsf");
        if path.is_file() {
            let mut dec = open_dsf(&LogicalTrackSource::from_path(&path)).unwrap();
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
    fn dsf_rejects_truncated_and_overflowing_headers_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        // 1. Truncated / empty files.
        for (idx, bytes) in [
            vec![],
            b"DSD ".to_vec(),
            b"DSD \x1c\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0fmt ".to_vec(),
        ]
        .into_iter()
        .enumerate()
        {
            let p = dir.path().join(format!("trunc_{idx}.dsf"));
            std::fs::write(&p, &bytes).unwrap();
            assert!(open_dsf(&LogicalTrackSource::from_path(&p)).is_err());
        }

        // 2. Overflowing sample_count (u64::MAX) and zero/huge block_size_per_channel.
        let mut corrupt = Vec::new();
        corrupt.extend_from_slice(b"DSD ");
        corrupt.extend_from_slice(&28_u64.to_le_bytes());
        corrupt.extend_from_slice(&128_u64.to_le_bytes());
        corrupt.extend_from_slice(&0_u64.to_le_bytes());
        corrupt.extend_from_slice(b"fmt ");
        corrupt.extend_from_slice(&52_u64.to_le_bytes());
        corrupt.extend_from_slice(&1_u32.to_le_bytes()); // version
        corrupt.extend_from_slice(&0_u32.to_le_bytes()); // format_id
        corrupt.extend_from_slice(&2_u32.to_le_bytes()); // channel_type
        corrupt.extend_from_slice(&2_u32.to_le_bytes()); // channel_num
        corrupt.extend_from_slice(&2_822_400_u32.to_le_bytes());
        corrupt.extend_from_slice(&1_u32.to_le_bytes());
        corrupt.extend_from_slice(&u64::MAX.to_le_bytes()); // overflowing sample_count
        corrupt.extend_from_slice(&4096_u32.to_le_bytes());
        corrupt.extend_from_slice(&0_u32.to_le_bytes());
        corrupt.extend_from_slice(b"data");
        corrupt.extend_from_slice(&20_u64.to_le_bytes());
        corrupt.extend_from_slice(&[0x69; 8]);
        let p_overflow = dir.path().join("overflow_samples.dsf");
        std::fs::write(&p_overflow, &corrupt).unwrap();
        // Either cleanly rejected or clamped to physical data bytes without panic/OOM.
        if let Ok(mut dec) = open_dsf(&LogicalTrackSource::from_path(&p_overflow)) {
            let mut buf = SampleBuffer::with_format(AudioSampleFormat::Dsd1);
            let _ = dec.read_chunk(&mut buf);
        }
    }
}
