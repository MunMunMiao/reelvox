use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, StreamInfo};
use flacenc::config;
use flacenc::error::Verify;
use flacenc::source::{Fill, FrameBuf};
use md5::{Digest, Md5};
use rv_core::{AudioSampleFormat, AudioStreamSpec};

use crate::buffer::SampleBuffer;
use crate::encoder::{AudioStreamEncoder, EncodedStreamSummary};
use crate::error::CodecError;

const FLAC_BLOCK_FRAMES: usize = 4096;
const FLAC_PADDING_LEN: usize = 8192;
const STREAMINFO_OFFSET: u64 = 8;
const STREAMINFO_LEN: usize = 34;

#[derive(Debug)]
pub(crate) struct FlacStreamEncoder {
    writer: BufWriter<File>,
    spec: AudioStreamSpec,
    config: flacenc::error::Verified<config::Encoder>,
    stream_info: StreamInfo,
    pending_interleaved: Vec<i32>,
    md5: Md5,
    frame_number: usize,
    total_frames: u64,
    bytes_written: u64,
}

impl FlacStreamEncoder {
    pub(crate) fn open(
        path: &Path,
        spec: AudioStreamSpec,
        compression_level: u8,
    ) -> Result<Self, CodecError> {
        let bits_per_sample = match spec.sample_format {
            AudioSampleFormat::S16 => 16usize,
            AudioSampleFormat::S24 => 24usize,
            AudioSampleFormat::S32
            | AudioSampleFormat::F32
            | AudioSampleFormat::F64
            | AudioSampleFormat::Dsd1 => {
                return Err(CodecError::unsupported(format!(
                    "FLAC encoder supports S16/S24 only, got {:?}",
                    spec.sample_format
                )));
            }
        };
        if spec.channels == 0 || spec.channels > 8 {
            return Err(CodecError::unsupported(format!(
                "FLAC encoder supports 1..=8 channels, got {}",
                spec.channels
            )));
        }
        if spec.sample_rate == 0 || spec.sample_rate > 1_048_575 {
            return Err(CodecError::unsupported(format!(
                "FLAC encoder invalid sample rate {}",
                spec.sample_rate
            )));
        }

        let mut cfg = config::Encoder::default();
        cfg.block_size = FLAC_BLOCK_FRAMES;
        cfg.multithread = false;
        match compression_level {
            0 => {
                cfg.subframe_coding.use_lpc = false;
                cfg.subframe_coding.use_fixed = true;
            }
            1..=4 => {
                cfg.subframe_coding.use_lpc = true;
                cfg.subframe_coding.use_fixed = true;
                cfg.subframe_coding.qlpc.lpc_order = 8;
            }
            _ => {}
        }
        let verified_cfg = cfg
            .into_verified()
            .map_err(|e| CodecError::corrupt(format!("invalid flacenc config: {e:?}")))?;

        let stream_info = StreamInfo::new(
            spec.sample_rate as usize,
            spec.channels as usize,
            bits_per_sample,
        )
        .map_err(|e| CodecError::corrupt(format!("invalid FLAC stream info: {e:?}")))?;

        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| CodecError::io(format!("create FLAC {}: {e}", path.display())))?;
        let mut writer = BufWriter::new(file);

        // `fLaC` marker (4 bytes)
        writer
            .write_all(b"fLaC")
            .map_err(|e| CodecError::io(format!("write FLAC magic: {e}")))?;
        // STREAMINFO metadata header (is_last = 0, type = 0, len = 34)
        writer
            .write_all(&[0x00, 0x00, 0x00, STREAMINFO_LEN as u8])
            .map_err(|e| CodecError::io(format!("write FLAC STREAMINFO header: {e}")))?;
        writer
            .write_all(&[0u8; STREAMINFO_LEN])
            .map_err(|e| CodecError::io(format!("write FLAC STREAMINFO placeholder: {e}")))?;

        // PADDING metadata block (is_last = 1, type = 1, len = 8192 = 0x002000)
        writer
            .write_all(&[0x81, 0x00, 0x20, 0x00])
            .map_err(|e| CodecError::io(format!("write FLAC PADDING header: {e}")))?;
        writer
            .write_all(&[0u8; FLAC_PADDING_LEN])
            .map_err(|e| CodecError::io(format!("write FLAC PADDING payload: {e}")))?;

        let header_bytes = (4 + 4 + STREAMINFO_LEN + 4 + FLAC_PADDING_LEN) as u64;

        Ok(Self {
            writer,
            spec: spec.clone(),
            config: verified_cfg,
            stream_info,
            pending_interleaved: Vec::with_capacity(FLAC_BLOCK_FRAMES * spec.channels as usize),
            md5: Md5::new(),
            frame_number: 0,
            total_frames: 0,
            bytes_written: header_bytes,
        })
    }

    fn flush_chunk(&mut self, frames: usize) -> Result<(), CodecError> {
        if frames == 0 {
            return Ok(());
        }
        let ch = self.spec.channels as usize;
        let sample_count = frames
            .checked_mul(ch)
            .ok_or_else(|| CodecError::corrupt("FLAC sample count overflow"))?;
        let mut fb = FrameBuf::with_size(ch, frames)
            .map_err(|e| CodecError::corrupt(format!("FLAC FrameBuf init: {e:?}")))?;
        fb.fill_interleaved(&self.pending_interleaved[..sample_count])
            .map_err(|e| CodecError::corrupt(format!("FLAC fill_interleaved: {e:?}")))?;

        let frame = flacenc::encode_fixed_size_frame(
            &self.config,
            &fb,
            self.frame_number,
            &self.stream_info,
        )
        .map_err(|e| CodecError::corrupt(format!("FLAC frame encode: {e:?}")))?;

        self.stream_info.update_frame_info(&frame);

        let mut sink = ByteSink::new();
        frame
            .write(&mut sink)
            .map_err(|e| CodecError::corrupt(format!("FLAC frame serialize: {e:?}")))?;
        let bytes = sink.as_slice();
        self.writer
            .write_all(bytes)
            .map_err(|e| CodecError::io(format!("write FLAC frame: {e}")))?;
        self.bytes_written = self.bytes_written.saturating_add(bytes.len() as u64);
        self.frame_number = self.frame_number.saturating_add(1);
        self.total_frames = self.total_frames.saturating_add(frames as u64);
        self.pending_interleaved.drain(..sample_count);
        Ok(())
    }
}

impl AudioStreamEncoder for FlacStreamEncoder {
    fn write_block(&mut self, block: &SampleBuffer) -> Result<(), CodecError> {
        let ch = self.spec.channels as usize;
        match (self.spec.sample_format, block) {
            (AudioSampleFormat::S16, SampleBuffer::S16(samples)) => {
                if samples.len() % ch != 0 {
                    return Err(CodecError::corrupt(
                        "FLAC S16 block length not aligned to channel count",
                    ));
                }
                for &s in samples {
                    self.md5.update(s.to_le_bytes());
                    self.pending_interleaved.push(i32::from(s));
                }
            }
            (AudioSampleFormat::S24, SampleBuffer::S24(samples)) => {
                if samples.len() % ch != 0 {
                    return Err(CodecError::corrupt(
                        "FLAC S24 block length not aligned to channel count",
                    ));
                }
                for &s in samples {
                    let clamped = s.clamp(-8_388_608, 8_388_607);
                    let le = clamped.to_le_bytes();
                    self.md5.update(&le[..3]);
                    self.pending_interleaved.push(clamped);
                }
            }
            _ => {
                return Err(CodecError::unsupported(format!(
                    "FLAC encoder format mismatch: expected {:?}, got {:?}",
                    self.spec.sample_format,
                    block.format()
                )));
            }
        }

        let block_samples = FLAC_BLOCK_FRAMES * ch;
        while self.pending_interleaved.len() >= block_samples {
            self.flush_chunk(FLAC_BLOCK_FRAMES)?;
        }
        Ok(())
    }

    fn finalize(mut self: Box<Self>) -> Result<EncodedStreamSummary, CodecError> {
        let ch = self.spec.channels as usize;
        let rem_frames = self.pending_interleaved.len() / ch;
        if rem_frames > 0 {
            self.flush_chunk(rem_frames)?;
        }
        if self.total_frames == 0 {
            self.stream_info
                .set_block_sizes(0, 0)
                .map_err(|e| CodecError::corrupt(format!("FLAC empty block sizes: {e:?}")))?;
        } else {
            self.stream_info
                .set_block_sizes(FLAC_BLOCK_FRAMES, FLAC_BLOCK_FRAMES)
                .map_err(|e| CodecError::corrupt(format!("FLAC fixed block sizes: {e:?}")))?;
        }
        let digest: [u8; 16] = self.md5.finalize().into();
        self.stream_info.set_md5_digest(&digest);

        let mut info_sink = ByteSink::new();
        self.stream_info
            .write(&mut info_sink)
            .map_err(|e| CodecError::corrupt(format!("FLAC serialize STREAMINFO: {e:?}")))?;
        let info_bytes = info_sink.as_slice();
        if info_bytes.len() != STREAMINFO_LEN {
            return Err(CodecError::corrupt(format!(
                "unexpected FLAC STREAMINFO length {} != {}",
                info_bytes.len(),
                STREAMINFO_LEN
            )));
        }

        self.writer
            .flush()
            .map_err(|e| CodecError::io(format!("flush FLAC frames: {e}")))?;
        let mut file = self
            .writer
            .into_inner()
            .map_err(|e| CodecError::io(format!("unwrap FLAC BufWriter: {e}")))?;
        file.seek(SeekFrom::Start(STREAMINFO_OFFSET))
            .map_err(|e| CodecError::io(format!("seek FLAC STREAMINFO: {e}")))?;
        file.write_all(info_bytes)
            .map_err(|e| CodecError::io(format!("patch FLAC STREAMINFO: {e}")))?;
        file.flush()
            .map_err(|e| CodecError::io(format!("flush patched FLAC: {e}")))?;

        Ok(EncodedStreamSummary {
            total_frames: self.total_frames,
            bytes_written: self.bytes_written,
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
    use crate::encoder::open_flac_encoder;
    use crate::symphonia_dec::open_symphonia;

    fn temp_flac_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("rv_codec_test_{tag}_{nanos}.flac"))
    }

    #[test]
    fn flac_encoder_writes_8kb_padding_valid_md5_and_roundtrips_24bit_pcm_via_symphonia() {
        let path = temp_flac_path("flac_s24_padding");
        let spec = AudioStreamSpec {
            sample_rate: 96_000,
            channels: 2,
            bits_per_sample: Some(24),
            sample_format: AudioSampleFormat::S24,
        };
        let mut enc = open_flac_encoder(&path, spec, 5).expect("open_flac_encoder");

        // 5000 frames (>1 4096-frame block + partial trailing frame)
        let mut input = Vec::with_capacity(5000 * 2);
        let mut expected_md5 = Md5::new();
        for i in 0..5000i32 {
            let l = ((i * 17_321) % 8_000_000) - 4_000_000;
            let r = -((i * 11_987) % 8_000_000) + 2_000_000;
            expected_md5.update(&l.to_le_bytes()[..3]);
            expected_md5.update(&r.to_le_bytes()[..3]);
            input.push(l);
            input.push(r);
        }
        let expected_digest: [u8; 16] = expected_md5.finalize().into();

        enc.write_block(&SampleBuffer::S24(input[..3000].to_vec()))
            .expect("write chunk 1");
        enc.write_block(&SampleBuffer::S24(input[3000..].to_vec()))
            .expect("write chunk 2");
        let summary = enc.finalize().expect("finalize");
        assert_eq!(summary.total_frames, 5000);
        assert!(!summary.upgraded_to_rf64);

        let raw = fs::read(&path).expect("read encoded flac");
        assert_eq!(&raw[0..4], b"fLaC");
        // STREAMINFO header: is_last=0, type=0, len=34
        assert_eq!(&raw[4..8], &[0x00, 0x00, 0x00, 34]);
        // MD5 at STREAMINFO bytes [18..34] -> file offset 8 + 18 = 26..42
        assert_eq!(&raw[26..42], &expected_digest);
        // PADDING block at offset 42..46: is_last=1 (0x80) | type=1 = 0x81, len=8192 (0x002000)
        assert_eq!(&raw[42..46], &[0x81, 0x00, 0x20, 0x00]);
        assert!(raw[46..46 + 8192].iter().all(|&b| b == 0));

        // Round-trip via Symphonia decoder
        let mut dec = open_symphonia(&LogicalTrackSource::from_path(path.clone()))
            .expect("open encoded FLAC with symphonia");
        assert_eq!(dec.spec().sample_rate, 96_000);
        assert_eq!(dec.spec().channels, 2);
        assert_eq!(dec.spec().sample_format, AudioSampleFormat::S24);

        let mut decoded = Vec::new();
        let mut buf = SampleBuffer::S24(Vec::new());
        while dec.read_chunk(&mut buf).expect("decode block") > 0 {
            if let SampleBuffer::S24(samples) = &buf {
                decoded.extend_from_slice(samples);
            }
        }
        assert_eq!(decoded, input);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn flac_encoder_rejects_f32_and_dsd() {
        let path = temp_flac_path("flac_reject");
        for fmt in [
            AudioSampleFormat::S32,
            AudioSampleFormat::F32,
            AudioSampleFormat::F64,
            AudioSampleFormat::Dsd1,
        ] {
            let err = open_flac_encoder(
                &path,
                AudioStreamSpec {
                    sample_rate: 48_000,
                    channels: 2,
                    bits_per_sample: None,
                    sample_format: fmt,
                },
                5,
            )
            .err()
            .expect("must reject unsupported format");
            assert_eq!(err.code, crate::CodecErrorCode::UnsupportedFormat);
        }
    }
}
