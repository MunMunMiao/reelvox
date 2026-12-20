use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use rv_core::{AudioSampleFormat, AudioStreamSpec};

use crate::buffer::SampleBuffer;
use crate::encoder::{AudioStreamEncoder, EncodedStreamSummary};
use crate::error::CodecError;

const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: [u8; 16] = [
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

#[derive(Debug)]
pub(crate) struct WavRf64StreamEncoder {
    writer: BufWriter<File>,
    spec: AudioStreamSpec,
    rf64_threshold_bytes: u64,
    fmt_chunk_len: u64,
    data_header_offset: u64,
    data_bytes: u64,
    total_frames: u64,
}

impl WavRf64StreamEncoder {
    pub(crate) fn open(
        path: &Path,
        spec: AudioStreamSpec,
        rf64_threshold_bytes: u64,
    ) -> Result<Self, CodecError> {
        if spec.channels == 0 || spec.sample_rate == 0 {
            return Err(CodecError::unsupported(
                "WAV/RF64 encoder requires non-zero channels and sample rate",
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
                    "WAV/RF64 encoder does not accept raw 1-bit DSD",
                ));
            }
        };

        let bytes_per_sample = bits_per_sample / 8;
        let block_align = spec
            .channels
            .checked_mul(bytes_per_sample)
            .ok_or_else(|| CodecError::corrupt("WAV block_align overflow"))?;
        let byte_rate = spec
            .sample_rate
            .checked_mul(u32::from(block_align))
            .ok_or_else(|| CodecError::corrupt("WAV byte_rate overflow"))?;

        let use_extensible = spec.channels > 2 || bits_per_sample > 16;
        let fmt_chunk = build_wav_fmt_chunk(
            spec.channels,
            spec.sample_rate,
            byte_rate,
            block_align,
            bits_per_sample,
            is_float,
            use_extensible,
        );
        let fmt_chunk_len = fmt_chunk.len() as u64;

        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| CodecError::io(format!("create WAV/RF64 {}: {e}", path.display())))?;
        let mut writer = BufWriter::new(file);

        // 12-byte RIFF/WAVE header
        writer
            .write_all(b"RIFF\x00\x00\x00\x00WAVE")
            .map_err(|e| CodecError::io(format!("write RIFF header: {e}")))?;
        // 36-byte JUNK placeholder (exact size of 8-byte ds64 header + 28-byte ds64 payload)
        writer
            .write_all(b"JUNK")
            .map_err(|e| CodecError::io(format!("write JUNK id: {e}")))?;
        writer
            .write_all(&28u32.to_le_bytes())
            .map_err(|e| CodecError::io(format!("write JUNK size: {e}")))?;
        writer
            .write_all(&[0u8; 28])
            .map_err(|e| CodecError::io(format!("write JUNK payload: {e}")))?;
        // fmt  chunk
        writer
            .write_all(&fmt_chunk)
            .map_err(|e| CodecError::io(format!("write fmt chunk: {e}")))?;
        let data_header_offset = 12 + 36 + fmt_chunk_len;
        // data chunk header
        writer
            .write_all(b"data\x00\x00\x00\x00")
            .map_err(|e| CodecError::io(format!("write data header: {e}")))?;

        Ok(Self {
            writer,
            spec,
            rf64_threshold_bytes,
            fmt_chunk_len,
            data_header_offset,
            data_bytes: 0,
            total_frames: 0,
        })
    }
}

pub(crate) fn build_wav_fmt_chunk(
    channels: u16,
    sample_rate: u32,
    byte_rate: u32,
    block_align: u16,
    bits_per_sample: u16,
    is_float: bool,
    use_extensible: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(48);
    out.extend_from_slice(b"fmt ");
    if use_extensible {
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&0xFFFEu16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits_per_sample.to_le_bytes());
        out.extend_from_slice(&22u16.to_le_bytes()); // cbSize
        out.extend_from_slice(&bits_per_sample.to_le_bytes()); // wValidBitsPerSample
        out.extend_from_slice(&default_channel_mask(channels).to_le_bytes());
        out.extend_from_slice(if is_float {
            &KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            &KSDATAFORMAT_SUBTYPE_PCM
        });
    } else {
        let format_tag: u16 = if is_float { 3 } else { 1 };
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&format_tag.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits_per_sample.to_le_bytes());
    }
    out
}

const fn default_channel_mask(channels: u16) -> u32 {
    match channels {
        1 => 0x0004,
        2 => 0x0003,
        3 => 0x0007,
        4 => 0x0033,
        5 => 0x0037,
        6 => 0x003F,
        7 => 0x013F,
        8 => 0x063F,
        _ => 0,
    }
}

pub(crate) fn write_pcm_le_block<W: Write>(
    writer: &mut W,
    spec: AudioStreamSpec,
    block: &SampleBuffer,
) -> Result<(u64, u64), CodecError> {
    let ch = usize::from(spec.channels);
    match (spec.sample_format, block) {
        (AudioSampleFormat::S16, SampleBuffer::S16(samples)) => {
            if samples.len() % ch != 0 {
                return Err(CodecError::corrupt("unaligned S16 sample block"));
            }
            let mut bytes = Vec::with_capacity(samples.len() * 2);
            for &s in samples {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            writer
                .write_all(&bytes)
                .map_err(|e| CodecError::io(format!("write S16 PCM: {e}")))?;
            Ok(((samples.len() / ch) as u64, bytes.len() as u64))
        }
        (AudioSampleFormat::S24, SampleBuffer::S24(samples)) => {
            if samples.len() % ch != 0 {
                return Err(CodecError::corrupt("unaligned S24 sample block"));
            }
            let mut bytes = Vec::with_capacity(samples.len() * 3);
            for &s in samples {
                let le = s.clamp(-8_388_608, 8_388_607).to_le_bytes();
                bytes.extend_from_slice(&le[..3]);
            }
            writer
                .write_all(&bytes)
                .map_err(|e| CodecError::io(format!("write S24 PCM: {e}")))?;
            Ok(((samples.len() / ch) as u64, bytes.len() as u64))
        }
        (AudioSampleFormat::S32, SampleBuffer::S32(samples)) => {
            if samples.len() % ch != 0 {
                return Err(CodecError::corrupt("unaligned S32 sample block"));
            }
            let mut bytes = Vec::with_capacity(samples.len() * 4);
            for &s in samples {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            writer
                .write_all(&bytes)
                .map_err(|e| CodecError::io(format!("write S32 PCM: {e}")))?;
            Ok(((samples.len() / ch) as u64, bytes.len() as u64))
        }
        (AudioSampleFormat::F32, SampleBuffer::F32(samples)) => {
            if samples.len() % ch != 0 {
                return Err(CodecError::corrupt("unaligned F32 sample block"));
            }
            let mut bytes = Vec::with_capacity(samples.len() * 4);
            for &s in samples {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            writer
                .write_all(&bytes)
                .map_err(|e| CodecError::io(format!("write F32 PCM: {e}")))?;
            Ok(((samples.len() / ch) as u64, bytes.len() as u64))
        }
        (AudioSampleFormat::F64, SampleBuffer::F64(samples)) => {
            if samples.len() % ch != 0 {
                return Err(CodecError::corrupt("unaligned F64 sample block"));
            }
            let mut bytes = Vec::with_capacity(samples.len() * 8);
            for &s in samples {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            writer
                .write_all(&bytes)
                .map_err(|e| CodecError::io(format!("write F64 PCM: {e}")))?;
            Ok(((samples.len() / ch) as u64, bytes.len() as u64))
        }
        _ => Err(CodecError::unsupported(format!(
            "encoder format mismatch: expected {:?}, got {:?}",
            spec.sample_format,
            block.format()
        ))),
    }
}

impl AudioStreamEncoder for WavRf64StreamEncoder {
    fn write_block(&mut self, block: &SampleBuffer) -> Result<(), CodecError> {
        let (frames, bytes) = write_pcm_le_block(&mut self.writer, self.spec.clone(), block)?;
        self.total_frames = self.total_frames.saturating_add(frames);
        self.data_bytes = self.data_bytes.saturating_add(bytes);
        Ok(())
    }

    fn finalize(mut self: Box<Self>) -> Result<EncodedStreamSummary, CodecError> {
        let pad_byte = u64::from(self.data_bytes % 2 == 1);
        if pad_byte == 1 {
            self.writer
                .write_all(&[0u8])
                .map_err(|e| CodecError::io(format!("write RIFF pad byte: {e}")))?;
        }
        self.writer
            .flush()
            .map_err(|e| CodecError::io(format!("flush WAV/RF64 data: {e}")))?;
        let mut file = self
            .writer
            .into_inner()
            .map_err(|e| CodecError::io(format!("unwrap WAV/RF64 writer: {e}")))?;

        let riff_payload_size = 4 + 36 + self.fmt_chunk_len + 8 + self.data_bytes + pad_byte;
        let upgraded = riff_payload_size >= self.rf64_threshold_bytes
            || self.data_bytes >= u64::from(u32::MAX)
            || riff_payload_size >= u64::from(u32::MAX);

        if upgraded {
            file.seek(SeekFrom::Start(0))
                .map_err(|e| CodecError::io(format!("seek RF64 header: {e}")))?;
            file.write_all(b"RF64")
                .map_err(|e| CodecError::io(format!("write RF64 id: {e}")))?;
            file.write_all(&u32::MAX.to_le_bytes())
                .map_err(|e| CodecError::io(format!("write RF64 sentinel: {e}")))?;
            file.write_all(b"WAVE")
                .map_err(|e| CodecError::io(format!("write WAVE id: {e}")))?;

            // Overwrite JUNK with ds64
            file.write_all(b"ds64")
                .map_err(|e| CodecError::io(format!("write ds64 id: {e}")))?;
            file.write_all(&28u32.to_le_bytes())
                .map_err(|e| CodecError::io(format!("write ds64 size: {e}")))?;
            file.write_all(&riff_payload_size.to_le_bytes())
                .map_err(|e| CodecError::io(format!("write ds64 riff_size: {e}")))?;
            file.write_all(&self.data_bytes.to_le_bytes())
                .map_err(|e| CodecError::io(format!("write ds64 data_size: {e}")))?;
            file.write_all(&self.total_frames.to_le_bytes())
                .map_err(|e| CodecError::io(format!("write ds64 sample_count: {e}")))?;
            file.write_all(&0u32.to_le_bytes())
                .map_err(|e| CodecError::io(format!("write ds64 table_len: {e}")))?;

            file.seek(SeekFrom::Start(self.data_header_offset + 4))
                .map_err(|e| CodecError::io(format!("seek RF64 data size: {e}")))?;
            file.write_all(&u32::MAX.to_le_bytes())
                .map_err(|e| CodecError::io(format!("write RF64 data sentinel: {e}")))?;
        } else {
            file.seek(SeekFrom::Start(4))
                .map_err(|e| CodecError::io(format!("seek RIFF size: {e}")))?;
            file.write_all(&(riff_payload_size as u32).to_le_bytes())
                .map_err(|e| CodecError::io(format!("write RIFF size: {e}")))?;

            file.seek(SeekFrom::Start(self.data_header_offset + 4))
                .map_err(|e| CodecError::io(format!("seek RIFF data size: {e}")))?;
            file.write_all(&(self.data_bytes as u32).to_le_bytes())
                .map_err(|e| CodecError::io(format!("write RIFF data size: {e}")))?;
        }
        file.flush()
            .map_err(|e| CodecError::io(format!("flush finalized WAV/RF64: {e}")))?;

        Ok(EncodedStreamSummary {
            total_frames: self.total_frames,
            bytes_written: 8 + riff_payload_size,
            upgraded_to_rf64: upgraded,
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
    use crate::encoder::{open_wav_rf64_encoder, open_wav_rf64_encoder_with_threshold};
    use crate::rf64_w64::open_rf64_or_w64;
    use crate::symphonia_dec::open_symphonia;

    fn temp_wav_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("rv_codec_test_{tag}_{nanos}.wav"))
    }

    #[test]
    fn wav_rf64_encoder_stays_riff_below_threshold_and_upgrades_in_place_to_rf64_ds64_above_threshold()
     {
        let riff_path = temp_wav_path("stays_riff");
        let rf64_path = temp_wav_path("upgrades_rf64");
        let spec = AudioStreamSpec {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: Some(24),
            sample_format: AudioSampleFormat::S24,
        };

        let samples: Vec<i32> = (0..1024i32)
            .flat_map(|i| [(i * 4096) - 2_000_000, -(i * 2048) + 1_000_000])
            .collect();

        // 1) Below threshold -> stays RIFF + JUNK, roundtrips via Symphonia
        let mut enc_riff =
            open_wav_rf64_encoder(&riff_path, spec.clone()).expect("open riff encoder");
        enc_riff
            .write_block(&SampleBuffer::S24(samples.clone()))
            .expect("write riff block");
        let sum_riff = enc_riff.finalize().expect("finalize riff");
        assert!(!sum_riff.upgraded_to_rf64);
        assert_eq!(sum_riff.total_frames, 1024);

        let raw_riff = fs::read(&riff_path).expect("read riff");
        assert_eq!(&raw_riff[0..4], b"RIFF");
        assert_eq!(&raw_riff[12..16], b"JUNK");

        let mut sym = open_symphonia(&LogicalTrackSource::from_path(riff_path.clone()))
            .expect("decode RIFF via symphonia");
        let mut decoded_riff = Vec::new();
        let mut buf = SampleBuffer::S24(Vec::new());
        while sym.read_chunk(&mut buf).expect("sym next") > 0 {
            if let SampleBuffer::S24(v) = &buf {
                decoded_riff.extend_from_slice(v);
            }
        }
        assert_eq!(decoded_riff, samples);

        // 2) Above custom threshold -> upgrades in-place to RF64 + ds64, roundtrips via pure-Rust RF64 decoder
        let mut enc_rf64 =
            open_wav_rf64_encoder_with_threshold(&rf64_path, spec, 512).expect("open rf64 encoder");
        enc_rf64
            .write_block(&SampleBuffer::S24(samples.clone()))
            .expect("write rf64 block");
        let sum_rf64 = enc_rf64.finalize().expect("finalize rf64");
        assert!(sum_rf64.upgraded_to_rf64);
        assert_eq!(sum_rf64.total_frames, 1024);

        let raw_rf64 = fs::read(&rf64_path).expect("read rf64");
        assert_eq!(&raw_rf64[0..4], b"RF64");
        assert_eq!(&raw_rf64[4..8], &u32::MAX.to_le_bytes());
        assert_eq!(&raw_rf64[12..16], b"ds64");

        let mut rf64_dec = open_rf64_or_w64(&LogicalTrackSource::from_path(rf64_path.clone()))
            .expect("open rf64")
            .expect("must detect RF64");
        let mut decoded_rf64 = Vec::new();
        let mut buf2 = SampleBuffer::S24(Vec::new());
        while rf64_dec.read_chunk(&mut buf2).expect("rf64 next") > 0 {
            if let SampleBuffer::S24(v) = &buf2 {
                decoded_rf64.extend_from_slice(v);
            }
        }
        assert_eq!(decoded_rf64, samples);

        let _ = fs::remove_file(&riff_path);
        let _ = fs::remove_file(&rf64_path);
    }
}
