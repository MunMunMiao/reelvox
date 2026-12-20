use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use rv_core::{AudioSampleFormat, AudioStreamSpec};

use crate::buffer::SampleBuffer;
use crate::encoder::{AudioStreamEncoder, EncodedStreamSummary};
use crate::error::CodecError;

#[derive(Debug)]
pub(crate) struct AiffStreamEncoder {
    writer: BufWriter<File>,
    spec: AudioStreamSpec,
    is_aifc: bool,
    num_frames_offset: u64,
    ssnd_size_offset: u64,
    ssnd_data_bytes: u64,
    total_frames: u64,
}

impl AiffStreamEncoder {
    pub(crate) fn open(path: &Path, spec: AudioStreamSpec) -> Result<Self, CodecError> {
        if spec.channels == 0 || spec.sample_rate == 0 {
            return Err(CodecError::unsupported(
                "AIFF encoder requires non-zero channels and sample rate",
            ));
        }
        let (bits_per_sample, is_aifc, comp_tag, comp_name): (u16, bool, [u8; 4], &[u8; 8]) =
            match spec.sample_format {
                AudioSampleFormat::S16 => (16, false, *b"NONE", b"\x04none\x00\x00\x00"),
                AudioSampleFormat::S24 => (24, false, *b"NONE", b"\x04none\x00\x00\x00"),
                AudioSampleFormat::S32 => (32, false, *b"NONE", b"\x04none\x00\x00\x00"),
                AudioSampleFormat::F32 => (32, true, *b"fl32", b"\x07IEEE32 "),
                AudioSampleFormat::F64 => (64, true, *b"fl64", b"\x07IEEE64 "),
                AudioSampleFormat::Dsd1 => {
                    return Err(CodecError::unsupported(
                        "AIFF/AIFC encoder does not accept raw 1-bit DSD",
                    ));
                }
            };

        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| CodecError::io(format!("create AIFF {}: {e}", path.display())))?;
        let mut writer = BufWriter::new(file);

        // FORM header (12 bytes)
        writer
            .write_all(b"FORM\x00\x00\x00\x00")
            .map_err(|e| CodecError::io(format!("write FORM header: {e}")))?;
        writer
            .write_all(if is_aifc { b"AIFC" } else { b"AIFF" })
            .map_err(|e| CodecError::io(format!("write AIFF/AIFC form type: {e}")))?;

        let mut offset = 12u64;
        if is_aifc {
            // FVER chunk: 4 bytes payload (0xA2805140)
            writer
                .write_all(b"FVER")
                .map_err(|e| CodecError::io(format!("write FVER id: {e}")))?;
            writer
                .write_all(&4u32.to_be_bytes())
                .map_err(|e| CodecError::io(format!("write FVER size: {e}")))?;
            writer
                .write_all(&0xA280_5140u32.to_be_bytes())
                .map_err(|e| CodecError::io(format!("write FVER timestamp: {e}")))?;
            offset += 12;
        }

        // COMM chunk
        let comm_size: u32 = if is_aifc { 18 + 4 + 8 } else { 18 };
        writer
            .write_all(b"COMM")
            .map_err(|e| CodecError::io(format!("write COMM id: {e}")))?;
        writer
            .write_all(&comm_size.to_be_bytes())
            .map_err(|e| CodecError::io(format!("write COMM size: {e}")))?;
        writer
            .write_all(&(spec.channels as i16).to_be_bytes())
            .map_err(|e| CodecError::io(format!("write COMM channels: {e}")))?;
        let num_frames_offset = offset + 8 + 2;
        writer
            .write_all(&0u32.to_be_bytes())
            .map_err(|e| CodecError::io(format!("write COMM num_frames: {e}")))?;
        writer
            .write_all(&(bits_per_sample as i16).to_be_bytes())
            .map_err(|e| CodecError::io(format!("write COMM sample_size: {e}")))?;
        writer
            .write_all(&encode_ieee80_be(spec.sample_rate))
            .map_err(|e| CodecError::io(format!("write COMM sample_rate: {e}")))?;
        if is_aifc {
            writer
                .write_all(&comp_tag)
                .map_err(|e| CodecError::io(format!("write COMM compressionType: {e}")))?;
            writer
                .write_all(comp_name)
                .map_err(|e| CodecError::io(format!("write COMM compressionName: {e}")))?;
        }
        offset += 8 + u64::from(comm_size);

        // SSND chunk header (8-byte chunk header + 8-byte offset/blockSize)
        let ssnd_size_offset = offset + 4;
        writer
            .write_all(b"SSND\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00")
            .map_err(|e| CodecError::io(format!("write SSND header: {e}")))?;

        Ok(Self {
            writer,
            spec,
            is_aifc,
            num_frames_offset,
            ssnd_size_offset,
            ssnd_data_bytes: 0,
            total_frames: 0,
        })
    }
}

/// Converts an integer sample rate (Hz) to 80-bit IEEE 754 extended big-endian bytes.
fn encode_ieee80_be(rate: u32) -> [u8; 10] {
    if rate == 0 {
        return [0u8; 10];
    }
    let leading = rate.leading_zeros();
    let exp = 16_383u16 + (31u16 - leading as u16);
    let mantissa = u64::from(rate) << (32 + leading);
    let mut out = [0u8; 10];
    out[0..2].copy_from_slice(&exp.to_be_bytes());
    out[2..10].copy_from_slice(&mantissa.to_be_bytes());
    out
}

impl AudioStreamEncoder for AiffStreamEncoder {
    fn write_block(&mut self, block: &SampleBuffer) -> Result<(), CodecError> {
        let ch = usize::from(self.spec.channels);
        let (frames, bytes): (u64, Vec<u8>) = match (self.spec.sample_format, block) {
            (AudioSampleFormat::S16, SampleBuffer::S16(samples)) => {
                if samples.len() % ch != 0 {
                    return Err(CodecError::corrupt("unaligned S16 AIFF block"));
                }
                let mut out = Vec::with_capacity(samples.len() * 2);
                for &s in samples {
                    out.extend_from_slice(&s.to_be_bytes());
                }
                ((samples.len() / ch) as u64, out)
            }
            (AudioSampleFormat::S24, SampleBuffer::S24(samples)) => {
                if samples.len() % ch != 0 {
                    return Err(CodecError::corrupt("unaligned S24 AIFF block"));
                }
                let mut out = Vec::with_capacity(samples.len() * 3);
                for &s in samples {
                    let be = s.clamp(-8_388_608, 8_388_607).to_be_bytes();
                    out.extend_from_slice(&be[1..4]);
                }
                ((samples.len() / ch) as u64, out)
            }
            (AudioSampleFormat::S32, SampleBuffer::S32(samples)) => {
                if samples.len() % ch != 0 {
                    return Err(CodecError::corrupt("unaligned S32 AIFF block"));
                }
                let mut out = Vec::with_capacity(samples.len() * 4);
                for &s in samples {
                    out.extend_from_slice(&s.to_be_bytes());
                }
                ((samples.len() / ch) as u64, out)
            }
            (AudioSampleFormat::F32, SampleBuffer::F32(samples)) => {
                if samples.len() % ch != 0 {
                    return Err(CodecError::corrupt("unaligned F32 AIFC block"));
                }
                let mut out = Vec::with_capacity(samples.len() * 4);
                for &s in samples {
                    out.extend_from_slice(&s.to_be_bytes());
                }
                ((samples.len() / ch) as u64, out)
            }
            (AudioSampleFormat::F64, SampleBuffer::F64(samples)) => {
                if samples.len() % ch != 0 {
                    return Err(CodecError::corrupt("unaligned F64 AIFC block"));
                }
                let mut out = Vec::with_capacity(samples.len() * 8);
                for &s in samples {
                    out.extend_from_slice(&s.to_be_bytes());
                }
                ((samples.len() / ch) as u64, out)
            }
            _ => {
                return Err(CodecError::unsupported(format!(
                    "AIFF encoder format mismatch: expected {:?}, got {:?}",
                    self.spec.sample_format,
                    block.format()
                )));
            }
        };

        self.writer
            .write_all(&bytes)
            .map_err(|e| CodecError::io(format!("write AIFF SSND samples: {e}")))?;
        self.total_frames = self.total_frames.saturating_add(frames);
        self.ssnd_data_bytes = self.ssnd_data_bytes.saturating_add(bytes.len() as u64);
        Ok(())
    }

    fn finalize(mut self: Box<Self>) -> Result<EncodedStreamSummary, CodecError> {
        let pad_byte = u64::from(self.ssnd_data_bytes % 2 == 1);
        if pad_byte == 1 {
            self.writer
                .write_all(&[0u8])
                .map_err(|e| CodecError::io(format!("write AIFF pad byte: {e}")))?;
        }
        self.writer
            .flush()
            .map_err(|e| CodecError::io(format!("flush AIFF: {e}")))?;
        let mut file = self
            .writer
            .into_inner()
            .map_err(|e| CodecError::io(format!("unwrap AIFF writer: {e}")))?;

        let ssnd_chunk_size = 8u64
            .checked_add(self.ssnd_data_bytes)
            .ok_or_else(|| CodecError::corrupt("AIFF SSND size overflow"))?;
        let form_size = (self.ssnd_size_offset + 4 + 8 + self.ssnd_data_bytes + pad_byte)
            .checked_sub(8)
            .ok_or_else(|| CodecError::corrupt("AIFF FORM size underflow"))?;

        let form_size_u32 = u32::try_from(form_size)
            .map_err(|_| CodecError::corrupt("AIFF stream exceeds 4 GiB FORM limit"))?;
        let ssnd_size_u32 = u32::try_from(ssnd_chunk_size)
            .map_err(|_| CodecError::corrupt("AIFF SSND exceeds 4 GiB limit"))?;
        let frames_u32 = u32::try_from(self.total_frames)
            .map_err(|_| CodecError::corrupt("AIFF frame count exceeds u32 limit"))?;

        file.seek(SeekFrom::Start(4))
            .map_err(|e| CodecError::io(format!("seek AIFF FORM size: {e}")))?;
        file.write_all(&form_size_u32.to_be_bytes())
            .map_err(|e| CodecError::io(format!("write AIFF FORM size: {e}")))?;

        file.seek(SeekFrom::Start(self.num_frames_offset))
            .map_err(|e| CodecError::io(format!("seek AIFF num_frames: {e}")))?;
        file.write_all(&frames_u32.to_be_bytes())
            .map_err(|e| CodecError::io(format!("write AIFF num_frames: {e}")))?;

        file.seek(SeekFrom::Start(self.ssnd_size_offset))
            .map_err(|e| CodecError::io(format!("seek AIFF SSND size: {e}")))?;
        file.write_all(&ssnd_size_u32.to_be_bytes())
            .map_err(|e| CodecError::io(format!("write AIFF SSND size: {e}")))?;

        file.flush()
            .map_err(|e| CodecError::io(format!("flush finalized AIFF: {e}")))?;

        let _ = self.is_aifc;
        Ok(EncodedStreamSummary {
            total_frames: self.total_frames,
            bytes_written: 8 + form_size,
            upgraded_to_rf64: false,
        })
    }
}
