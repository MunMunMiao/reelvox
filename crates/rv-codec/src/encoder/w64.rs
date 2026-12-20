use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use rv_core::{AudioSampleFormat, AudioStreamSpec};

use crate::buffer::SampleBuffer;
use crate::encoder::wav_rf64::{build_wav_fmt_chunk, write_pcm_le_block};
use crate::encoder::{AudioStreamEncoder, EncodedStreamSummary};
use crate::error::CodecError;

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

#[derive(Debug)]
pub(crate) struct W64StreamEncoder {
    writer: BufWriter<File>,
    spec: AudioStreamSpec,
    data_header_offset: u64,
    data_bytes: u64,
    total_frames: u64,
}

impl W64StreamEncoder {
    pub(crate) fn open(path: &Path, spec: AudioStreamSpec) -> Result<Self, CodecError> {
        if spec.channels == 0 || spec.sample_rate == 0 {
            return Err(CodecError::unsupported(
                "Wave64 encoder requires non-zero channels and sample rate",
            ));
        }
        let (bits_per_sample, is_float) = match spec.sample_format {
            AudioSampleFormat::S16 => (16u16, false),
            AudioSampleFormat::S24 => (24u16, false),
            AudioSampleFormat::S32 => (32u16, false),
            AudioSampleFormat::F32 => (32u16, true),
            AudioSampleFormat::F64 => (64u16, true),
            AudioSampleFormat::Dsd1 => {
                return Err(CodecError::unsupported(
                    "Wave64 encoder does not accept raw 1-bit DSD",
                ));
            }
        };

        let bytes_per_sample = bits_per_sample / 8;
        let block_align = spec
            .channels
            .checked_mul(bytes_per_sample)
            .ok_or_else(|| CodecError::corrupt("Wave64 block_align overflow"))?;
        let byte_rate = spec
            .sample_rate
            .checked_mul(u32::from(block_align))
            .ok_or_else(|| CodecError::corrupt("Wave64 byte_rate overflow"))?;

        let use_extensible = spec.channels > 2 || bits_per_sample > 16;
        let wav_fmt = build_wav_fmt_chunk(
            spec.channels,
            spec.sample_rate,
            byte_rate,
            block_align,
            bits_per_sample,
            is_float,
            use_extensible,
        );
        // Strip the 8-byte RIFF `fmt ` header to get the raw WAVEFORMAT(EX/EXTENSIBLE) body.
        let fmt_body = &wav_fmt[8..];
        let fmt_chunk_size = 24u64 + fmt_body.len() as u64;
        let fmt_pad = (8 - (fmt_chunk_size % 8)) % 8;

        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| CodecError::io(format!("create Wave64 {}: {e}", path.display())))?;
        let mut writer = BufWriter::new(file);

        // W64 riff chunk header (24 bytes) + wave GUID (16 bytes)
        writer
            .write_all(&W64_RIFF_GUID)
            .map_err(|e| CodecError::io(format!("write W64 RIFF GUID: {e}")))?;
        writer
            .write_all(&0u64.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write W64 RIFF size placeholder: {e}")))?;
        writer
            .write_all(&W64_WAVE_GUID)
            .map_err(|e| CodecError::io(format!("write W64 WAVE GUID: {e}")))?;

        // W64 fmt chunk (24-byte header + body + 8-byte alignment pad)
        writer
            .write_all(&W64_FMT_GUID)
            .map_err(|e| CodecError::io(format!("write W64 fmt GUID: {e}")))?;
        writer
            .write_all(&fmt_chunk_size.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write W64 fmt size: {e}")))?;
        writer
            .write_all(fmt_body)
            .map_err(|e| CodecError::io(format!("write W64 fmt body: {e}")))?;
        if fmt_pad > 0 {
            writer
                .write_all(&vec![0u8; fmt_pad as usize])
                .map_err(|e| CodecError::io(format!("write W64 fmt pad: {e}")))?;
        }

        let data_header_offset = 24 + 16 + fmt_chunk_size + fmt_pad;
        writer
            .write_all(&W64_DATA_GUID)
            .map_err(|e| CodecError::io(format!("write W64 data GUID: {e}")))?;
        writer
            .write_all(&0u64.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write W64 data size placeholder: {e}")))?;

        Ok(Self {
            writer,
            spec,
            data_header_offset,
            data_bytes: 0,
            total_frames: 0,
        })
    }
}

impl AudioStreamEncoder for W64StreamEncoder {
    fn write_block(&mut self, block: &SampleBuffer) -> Result<(), CodecError> {
        let (frames, bytes) = write_pcm_le_block(&mut self.writer, self.spec.clone(), block)?;
        self.total_frames = self.total_frames.saturating_add(frames);
        self.data_bytes = self.data_bytes.saturating_add(bytes);
        Ok(())
    }

    fn finalize(mut self: Box<Self>) -> Result<EncodedStreamSummary, CodecError> {
        let data_chunk_size = 24u64
            .checked_add(self.data_bytes)
            .ok_or_else(|| CodecError::corrupt("Wave64 data size overflow"))?;
        let data_pad = (8 - (data_chunk_size % 8)) % 8;
        if data_pad > 0 {
            self.writer
                .write_all(&vec![0u8; data_pad as usize])
                .map_err(|e| CodecError::io(format!("write W64 data pad: {e}")))?;
        }
        self.writer
            .flush()
            .map_err(|e| CodecError::io(format!("flush Wave64: {e}")))?;
        let mut file = self
            .writer
            .into_inner()
            .map_err(|e| CodecError::io(format!("unwrap Wave64 writer: {e}")))?;

        let total_riff_size = self.data_header_offset + data_chunk_size + data_pad;
        file.seek(SeekFrom::Start(16))
            .map_err(|e| CodecError::io(format!("seek W64 RIFF size: {e}")))?;
        file.write_all(&total_riff_size.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write W64 RIFF size: {e}")))?;

        file.seek(SeekFrom::Start(self.data_header_offset + 16))
            .map_err(|e| CodecError::io(format!("seek W64 data size: {e}")))?;
        file.write_all(&data_chunk_size.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write W64 data size: {e}")))?;

        file.flush()
            .map_err(|e| CodecError::io(format!("flush finalized Wave64: {e}")))?;

        Ok(EncodedStreamSummary {
            total_frames: self.total_frames,
            bytes_written: total_riff_size,
            upgraded_to_rf64: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::buffer::LogicalTrackSource;
    use crate::encoder::{open_aiff_encoder, open_w64_encoder};
    use crate::rf64_w64::open_rf64_or_w64;
    use crate::symphonia_dec::open_symphonia;

    fn temp_path(tag: &str, ext: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("rv_codec_test_{tag}_{nanos}.{ext}"))
    }

    #[test]
    fn aiff_and_w64_encoders_roundtrip_s24_and_f32_bit_identically() {
        let s24_samples: Vec<i32> = (0..1000i32)
            .flat_map(|i| [(i * 5111) - 2_500_000, -(i * 3331) + 1_200_000])
            .collect();
        let f32_samples: Vec<f32> = (0..1000i32)
            .flat_map(|i| [((i as f32) / 1000.0) - 0.5, 0.25 - ((i as f32) / 2000.0)])
            .collect();

        // 1) AIFF S24 roundtrip via Symphonia
        let aiff_path = temp_path("aiff_s24", "aiff");
        let aiff_spec = AudioStreamSpec {
            sample_rate: 44_100,
            channels: 2,
            bits_per_sample: Some(24),
            sample_format: AudioSampleFormat::S24,
        };
        let mut enc = open_aiff_encoder(&aiff_path, aiff_spec).expect("open aiff s24");
        enc.write_block(&SampleBuffer::S24(s24_samples.clone()))
            .expect("write aiff s24");
        let sum = enc.finalize().expect("finalize aiff s24");
        assert_eq!(sum.total_frames, 1000);
        let mut dec = open_symphonia(&LogicalTrackSource::from_path(aiff_path.clone()))
            .expect("decode aiff s24");
        let mut decoded = Vec::new();
        let mut buf = SampleBuffer::S24(Vec::new());
        while dec.read_chunk(&mut buf).expect("next") > 0 {
            if let SampleBuffer::S24(v) = &buf {
                decoded.extend_from_slice(v);
            }
        }
        assert_eq!(decoded, s24_samples);
        let _ = fs::remove_file(&aiff_path);

        // 2) AIFC F32 roundtrip via Symphonia
        let aifc_path = temp_path("aifc_f32", "aifc");
        let f32_spec = AudioStreamSpec {
            sample_rate: 96_000,
            channels: 2,
            bits_per_sample: Some(32),
            sample_format: AudioSampleFormat::F32,
        };
        let mut enc_f = open_aiff_encoder(&aifc_path, f32_spec).expect("open aifc f32");
        enc_f
            .write_block(&SampleBuffer::F32(f32_samples.clone()))
            .expect("write aifc f32");
        let sum_f = enc_f.finalize().expect("finalize aifc f32");
        assert_eq!(sum_f.total_frames, 1000);
        let mut dec_f = open_symphonia(&LogicalTrackSource::from_path(aifc_path.clone()))
            .expect("decode aifc f32");
        let mut decoded_f = Vec::new();
        let mut buf_f = SampleBuffer::F32(Vec::new());
        while dec_f.read_chunk(&mut buf_f).expect("next") > 0 {
            if let SampleBuffer::F32(v) = &buf_f {
                decoded_f.extend_from_slice(v);
            }
        }
        assert_eq!(decoded_f, f32_samples);
        let _ = fs::remove_file(&aifc_path);

        // 3) Wave64 S24 & F32 roundtrip via pure-Rust open_rf64_or_w64
        for (tag, fmt, input) in [
            (
                "w64_s24",
                AudioSampleFormat::S24,
                SampleBuffer::S24(s24_samples),
            ),
            (
                "w64_f32",
                AudioSampleFormat::F32,
                SampleBuffer::F32(f32_samples),
            ),
        ] {
            let p = temp_path(tag, "w64");
            let spec = AudioStreamSpec {
                sample_rate: 96_000,
                channels: 2,
                bits_per_sample: None,
                sample_format: fmt,
            };
            let mut enc = open_w64_encoder(&p, spec).expect("open w64");
            enc.write_block(&input).expect("write w64");
            let sum = enc.finalize().expect("finalize w64");
            assert_eq!(sum.total_frames, 1000);
            let mut dec = open_rf64_or_w64(&LogicalTrackSource::from_path(p.clone()))
                .expect("open w64")
                .expect("must detect w64");
            let mut out = SampleBuffer::with_format(fmt);
            let mut acc_s24 = Vec::new();
            let mut acc_f32 = Vec::new();
            while dec.read_chunk(&mut out).expect("next w64") > 0 {
                match &out {
                    SampleBuffer::S24(v) => acc_s24.extend_from_slice(v),
                    SampleBuffer::F32(v) => acc_f32.extend_from_slice(v),
                    _ => {}
                }
            }
            match &input {
                SampleBuffer::S24(v) => assert_eq!(&acc_s24, v),
                SampleBuffer::F32(v) => assert_eq!(&acc_f32, v),
                _ => {}
            }
            let _ = fs::remove_file(&p);
        }
    }
}
