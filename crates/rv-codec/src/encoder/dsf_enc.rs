use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use rv_core::{AudioSampleFormat, AudioStreamSpec};

use crate::buffer::SampleBuffer;
use crate::dsf::BIT_REVERSE_LUT;
use crate::encoder::{AudioStreamEncoder, EncodedStreamSummary};
use crate::error::CodecError;

const DSF_BLOCK_SIZE_PER_CH: usize = 4096;
const DSF_DSD_CHUNK_SIZE: u64 = 28;
const DSF_FMT_CHUNK_SIZE: u64 = 52;
const DSF_DATA_OFFSET: u64 = DSF_DSD_CHUNK_SIZE + DSF_FMT_CHUNK_SIZE; // 80

#[derive(Debug)]
pub(crate) struct DsfStreamEncoder {
    writer: BufWriter<File>,
    spec: AudioStreamSpec,
    channel_bufs: Vec<Vec<u8>>,
    total_byte_frames: u64,
    total_blocks: u64,
}

impl DsfStreamEncoder {
    pub(crate) fn open(path: &Path, spec: AudioStreamSpec) -> Result<Self, CodecError> {
        if spec.sample_format != AudioSampleFormat::Dsd1 {
            return Err(CodecError::unsupported(format!(
                "DSF encoder accepts Dsd1 only, got {:?}",
                spec.sample_format
            )));
        }
        if spec.channels == 0 || spec.channels > 6 || spec.sample_rate == 0 {
            return Err(CodecError::unsupported(format!(
                "DSF encoder invalid channels={} or sample_rate={}",
                spec.channels, spec.sample_rate
            )));
        }

        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| CodecError::io(format!("create DSF {}: {e}", path.display())))?;
        let mut writer = BufWriter::new(file);

        // `DSD ` chunk (28 bytes)
        writer
            .write_all(b"DSD ")
            .map_err(|e| CodecError::io(format!("write DSF DSD magic: {e}")))?;
        writer
            .write_all(&DSF_DSD_CHUNK_SIZE.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write DSF DSD chunk size: {e}")))?;
        writer
            .write_all(&0u64.to_le_bytes()) // total file_size placeholder (offset 12)
            .map_err(|e| CodecError::io(format!("write DSF file_size placeholder: {e}")))?;
        writer
            .write_all(&0u64.to_le_bytes()) // metadata_offset = 0 (offset 20)
            .map_err(|e| CodecError::io(format!("write DSF metadata_offset: {e}")))?;

        // `fmt ` chunk (52 bytes)
        writer
            .write_all(b"fmt ")
            .map_err(|e| CodecError::io(format!("write DSF fmt magic: {e}")))?;
        writer
            .write_all(&DSF_FMT_CHUNK_SIZE.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write DSF fmt size: {e}")))?;
        writer
            .write_all(&1u32.to_le_bytes()) // format_version = 1
            .map_err(|e| CodecError::io(format!("write DSF format_version: {e}")))?;
        writer
            .write_all(&0u32.to_le_bytes()) // format_id = 0 (DSD raw)
            .map_err(|e| CodecError::io(format!("write DSF format_id: {e}")))?;
        let channel_type = default_dsf_channel_type(spec.channels);
        writer
            .write_all(&channel_type.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write DSF channel_type: {e}")))?;
        writer
            .write_all(&u32::from(spec.channels).to_le_bytes())
            .map_err(|e| CodecError::io(format!("write DSF channel_num: {e}")))?;
        writer
            .write_all(&spec.sample_rate.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write DSF sample_rate: {e}")))?;
        writer
            .write_all(&1u32.to_le_bytes()) // bits_per_sample = 1 (LSB-first in DSF)
            .map_err(|e| CodecError::io(format!("write DSF bps: {e}")))?;
        writer
            .write_all(&0u64.to_le_bytes()) // sample_count placeholder (offset 60)
            .map_err(|e| CodecError::io(format!("write DSF sample_count placeholder: {e}")))?;
        writer
            .write_all(&(DSF_BLOCK_SIZE_PER_CH as u32).to_le_bytes())
            .map_err(|e| CodecError::io(format!("write DSF block_size_per_ch: {e}")))?;
        writer
            .write_all(&0u32.to_le_bytes()) // reserved = 0
            .map_err(|e| CodecError::io(format!("write DSF reserved: {e}")))?;

        // `data` chunk header (12 bytes)
        writer
            .write_all(b"data")
            .map_err(|e| CodecError::io(format!("write DSF data magic: {e}")))?;
        writer
            .write_all(&0u64.to_le_bytes()) // data chunk size placeholder (offset 84)
            .map_err(|e| CodecError::io(format!("write DSF data size placeholder: {e}")))?;

        let channel_bufs = (0..usize::from(spec.channels))
            .map(|_| Vec::with_capacity(DSF_BLOCK_SIZE_PER_CH))
            .collect();

        Ok(Self {
            writer,
            spec,
            channel_bufs,
            total_byte_frames: 0,
            total_blocks: 0,
        })
    }

    fn flush_full_blocks(&mut self) -> Result<(), CodecError> {
        let ch = usize::from(self.spec.channels);
        while self.channel_bufs[0].len() >= DSF_BLOCK_SIZE_PER_CH {
            for plane in &mut self.channel_bufs {
                self.writer
                    .write_all(&plane[..DSF_BLOCK_SIZE_PER_CH])
                    .map_err(|e| CodecError::io(format!("write DSF planar block: {e}")))?;
                plane.drain(..DSF_BLOCK_SIZE_PER_CH);
            }
            self.total_blocks = self.total_blocks.saturating_add(1);
        }
        let _ = ch;
        Ok(())
    }
}

const fn default_dsf_channel_type(channels: u16) -> u32 {
    match channels {
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 6,
        6 => 7,
        _ => 2,
    }
}

impl AudioStreamEncoder for DsfStreamEncoder {
    fn write_block(&mut self, block: &SampleBuffer) -> Result<(), CodecError> {
        let SampleBuffer::Dsd(msb_interleaved) = block else {
            return Err(CodecError::unsupported(format!(
                "DSF encoder accepts SampleBuffer::Dsd only, got {:?}",
                block.format()
            )));
        };
        let ch = usize::from(self.spec.channels);
        if msb_interleaved.len() % ch != 0 {
            return Err(CodecError::corrupt(
                "DSF input byte length not aligned to channel count",
            ));
        }

        for frame in msb_interleaved.chunks_exact(ch) {
            for (c, &b) in frame.iter().enumerate() {
                self.channel_bufs[c].push(BIT_REVERSE_LUT[usize::from(b)]);
            }
        }
        self.total_byte_frames = self
            .total_byte_frames
            .saturating_add((msb_interleaved.len() / ch) as u64);
        self.flush_full_blocks()
    }

    fn finalize(mut self: Box<Self>) -> Result<EncodedStreamSummary, CodecError> {
        if !self.channel_bufs[0].is_empty() {
            for plane in &mut self.channel_bufs {
                plane.resize(DSF_BLOCK_SIZE_PER_CH, 0x00);
                self.writer
                    .write_all(plane)
                    .map_err(|e| CodecError::io(format!("write DSF trailing block: {e}")))?;
                plane.clear();
            }
            self.total_blocks = self.total_blocks.saturating_add(1);
        }
        self.writer
            .flush()
            .map_err(|e| CodecError::io(format!("flush DSF: {e}")))?;
        let mut file = self
            .writer
            .into_inner()
            .map_err(|e| CodecError::io(format!("unwrap DSF writer: {e}")))?;

        let sample_count = self
            .total_byte_frames
            .checked_mul(8)
            .ok_or_else(|| CodecError::corrupt("DSF sample_count overflow"))?;
        let data_payload_bytes = self
            .total_blocks
            .checked_mul(DSF_BLOCK_SIZE_PER_CH as u64)
            .and_then(|v| v.checked_mul(u64::from(self.spec.channels)))
            .ok_or_else(|| CodecError::corrupt("DSF data size overflow"))?;
        let data_chunk_size = 12u64
            .checked_add(data_payload_bytes)
            .ok_or_else(|| CodecError::corrupt("DSF data chunk overflow"))?;
        let total_file_size = DSF_DATA_OFFSET
            .checked_add(data_chunk_size)
            .ok_or_else(|| CodecError::corrupt("DSF file_size overflow"))?;

        file.seek(SeekFrom::Start(12))
            .map_err(|e| CodecError::io(format!("seek DSF file_size: {e}")))?;
        file.write_all(&total_file_size.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write DSF file_size: {e}")))?;

        file.seek(SeekFrom::Start(64))
            .map_err(|e| CodecError::io(format!("seek DSF sample_count: {e}")))?;
        file.write_all(&sample_count.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write DSF sample_count: {e}")))?;

        file.seek(SeekFrom::Start(84))
            .map_err(|e| CodecError::io(format!("seek DSF data_chunk_size: {e}")))?;
        file.write_all(&data_chunk_size.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write DSF data_chunk_size: {e}")))?;

        file.flush()
            .map_err(|e| CodecError::io(format!("flush finalized DSF: {e}")))?;

        Ok(EncodedStreamSummary {
            total_frames: sample_count,
            bytes_written: total_file_size,
            upgraded_to_rf64: false,
        })
    }
}
