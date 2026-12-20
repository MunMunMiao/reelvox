use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use md5::{Digest, Md5};
use rv_core::{AudioSampleFormat, AudioStreamSpec};

use crate::buffer::SampleBuffer;
use crate::encoder::{AudioStreamEncoder, EncodedStreamSummary};
use crate::error::CodecError;

const WV_VERSION_5: u16 = 0x0410;
const WV_DSD_FLAG: u32 = 0x8000_0000;
const WV_MONO_FLAG: u32 = 0x0000_0004;
const WV_INITIAL_BLOCK: u32 = 0x0000_0800;
const WV_FINAL_BLOCK: u32 = 0x0000_1000;
const WV_MD5_FLAG: u32 = 0x1000_0000;
const WV_SAMPLE_RATE_CUSTOM: u32 = 0x0F << 23;

const ID_DSD_DATA: u8 = 0x0E;
const ID_SAMPLE_RATE: u8 = 0x27;
const ID_MD5_CHECKSUM: u8 = 0x29;

const WV_DSD_BLOCK_FRAMES: usize = 32_768;
const WV_MODE1_HBITS: u8 = 3;
const WV_MODE1_MAX_TOTAL: u32 = 1024;
const WV_MODE1_HARD_LIMIT: u32 = 1280;

#[derive(Debug)]
pub(crate) struct WavPackDsdStreamEncoder {
    writer: BufWriter<File>,
    spec: AudioStreamSpec,
    pending_msb_interleaved: Vec<u8>,
    md5: Md5,
    block_header_offsets: Vec<u64>,
    total_byte_frames: u64,
    bytes_written: u64,
}

impl WavPackDsdStreamEncoder {
    pub(crate) fn open(path: &Path, spec: AudioStreamSpec) -> Result<Self, CodecError> {
        if spec.sample_format != AudioSampleFormat::Dsd1 {
            return Err(CodecError::unsupported(format!(
                "WavPack DSD encoder accepts Dsd1 only, got {:?}",
                spec.sample_format
            )));
        }
        if spec.channels != 1 && spec.channels != 2 {
            return Err(CodecError::unsupported(format!(
                "WavPack DSD encoder supports 1 or 2 channels, got {}",
                spec.channels
            )));
        }
        if spec.sample_rate < 8 || !spec.sample_rate.is_multiple_of(8) {
            return Err(CodecError::unsupported(format!(
                "WavPack DSD encoder requires 1-bit rate divisible by 8, got {}",
                spec.sample_rate
            )));
        }

        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| CodecError::io(format!("create WavPack DSD {}: {e}", path.display())))?;

        Ok(Self {
            writer: BufWriter::new(file),
            spec: spec.clone(),
            pending_msb_interleaved: Vec::with_capacity(
                WV_DSD_BLOCK_FRAMES * usize::from(spec.channels),
            ),
            md5: Md5::new(),
            block_header_offsets: Vec::new(),
            total_byte_frames: 0,
            bytes_written: 0,
        })
    }

    fn flush_block(&mut self, byte_frames: usize) -> Result<(), CodecError> {
        if byte_frames == 0 {
            return Ok(());
        }
        let ch = usize::from(self.spec.channels);
        let byte_len = byte_frames
            .checked_mul(ch)
            .ok_or_else(|| CodecError::corrupt("WavPack block byte length overflow"))?;
        let block_bytes = &self.pending_msb_interleaved[..byte_len];

        let crc = wavpack_dsd_crc(block_bytes);
        let mode0 = encode_dsd_mode0(block_bytes);
        let mode1 = encode_dsd_mode1(block_bytes, ch, WV_MODE1_HBITS);
        let dsd_payload = if mode1.len() < mode0.len() {
            &mode1
        } else {
            &mode0
        };

        let byte_rate = self.spec.sample_rate / 8;
        let sr_bytes = encode_le_trimmed(byte_rate);
        let mut subblocks = Vec::with_capacity(16 + dsd_payload.len());
        append_subblock(&mut subblocks, ID_SAMPLE_RATE, &sr_bytes);
        append_subblock(&mut subblocks, ID_DSD_DATA, dsd_payload);

        let flags = WV_DSD_FLAG
            | WV_SAMPLE_RATE_CUSTOM
            | WV_INITIAL_BLOCK
            | WV_FINAL_BLOCK
            | WV_MD5_FLAG
            | if self.spec.channels == 1 {
                WV_MONO_FLAG
            } else {
                0
            };

        let block_index_u32 = u32::try_from(self.total_byte_frames & 0xFFFF_FFFF)
            .map_err(|_| CodecError::corrupt("WavPack block_index overflow"))?;
        let block_index_u8 = ((self.total_byte_frames >> 32) & 0xFF) as u8;
        let block_samples_u32 = u32::try_from(byte_frames)
            .map_err(|_| CodecError::corrupt("WavPack block_samples overflow"))?;
        let ck_size = u32::try_from(24 + subblocks.len())
            .map_err(|_| CodecError::corrupt("WavPack ck_size overflow"))?;

        self.block_header_offsets.push(self.bytes_written);
        write_wvpk_header(
            &mut self.writer,
            ck_size,
            block_index_u8,
            0,
            u32::MAX,
            block_index_u32,
            block_samples_u32,
            flags,
            crc,
        )?;
        self.writer
            .write_all(&subblocks)
            .map_err(|e| CodecError::io(format!("write WavPack DSD subblocks: {e}")))?;

        self.bytes_written = self
            .bytes_written
            .saturating_add(32 + subblocks.len() as u64);
        self.total_byte_frames = self.total_byte_frames.saturating_add(byte_frames as u64);
        self.pending_msb_interleaved.drain(..byte_len);
        Ok(())
    }
}

impl AudioStreamEncoder for WavPackDsdStreamEncoder {
    fn write_block(&mut self, block: &SampleBuffer) -> Result<(), CodecError> {
        let SampleBuffer::Dsd(msb_interleaved) = block else {
            return Err(CodecError::unsupported(format!(
                "WavPack DSD encoder accepts SampleBuffer::Dsd only, got {:?}",
                block.format()
            )));
        };
        let ch = usize::from(self.spec.channels);
        if msb_interleaved.len() % ch != 0 {
            return Err(CodecError::corrupt(
                "WavPack DSD block length not aligned to channel count",
            ));
        }

        self.md5.update(msb_interleaved);
        self.pending_msb_interleaved
            .extend_from_slice(msb_interleaved);

        let max_bytes = WV_DSD_BLOCK_FRAMES * ch;
        while self.pending_msb_interleaved.len() >= max_bytes {
            self.flush_block(WV_DSD_BLOCK_FRAMES)?;
        }
        Ok(())
    }

    fn finalize(mut self: Box<Self>) -> Result<EncodedStreamSummary, CodecError> {
        let ch = usize::from(self.spec.channels);
        let rem_frames = self.pending_msb_interleaved.len() / ch;
        if rem_frames > 0 {
            self.flush_block(rem_frames)?;
        }

        // Write trailing zero-sample block carrying ID_MD5_CHECKSUM (0x29).
        let digest: [u8; 16] = self.md5.finalize().into();
        let mut md5_sub = Vec::with_capacity(20);
        append_subblock(&mut md5_sub, ID_MD5_CHECKSUM, &digest);
        let ck_size = u32::try_from(24 + md5_sub.len())
            .map_err(|_| CodecError::corrupt("WavPack MD5 block size overflow"))?;
        let total_lo = (self.total_byte_frames & 0xFFFF_FFFF) as u32;
        let total_hi = ((self.total_byte_frames >> 32) & 0xFF) as u8;

        write_wvpk_header(
            &mut self.writer,
            ck_size,
            0,
            total_hi,
            total_lo,
            0,
            0,
            WV_MD5_FLAG,
            0,
        )?;
        self.writer
            .write_all(&md5_sub)
            .map_err(|e| CodecError::io(format!("write WavPack MD5 subblock: {e}")))?;
        self.bytes_written = self.bytes_written.saturating_add(32 + md5_sub.len() as u64);

        self.writer
            .flush()
            .map_err(|e| CodecError::io(format!("flush WavPack DSD: {e}")))?;
        let mut file = self
            .writer
            .into_inner()
            .map_err(|e| CodecError::io(format!("unwrap WavPack writer: {e}")))?;

        // Patch total_samples across all written audio blocks.
        for offset in self.block_header_offsets {
            file.seek(SeekFrom::Start(offset + 11))
                .map_err(|e| CodecError::io(format!("seek WavPack total_samples: {e}")))?;
            file.write_all(&[total_hi])
                .map_err(|e| CodecError::io(format!("write WavPack total_hi: {e}")))?;
            file.write_all(&total_lo.to_le_bytes())
                .map_err(|e| CodecError::io(format!("write WavPack total_lo: {e}")))?;
        }
        file.flush()
            .map_err(|e| CodecError::io(format!("flush finalized WavPack: {e}")))?;

        Ok(EncodedStreamSummary {
            total_frames: self.total_byte_frames.saturating_mul(8),
            bytes_written: self.bytes_written,
            upgraded_to_rf64: false,
        })
    }
}

#[expect(clippy::too_many_arguments, reason = "32-byte WavPack header fields")]
fn write_wvpk_header<W: Write>(
    writer: &mut W,
    ck_size: u32,
    block_index_u8: u8,
    total_samples_u8: u8,
    total_samples: u32,
    block_index: u32,
    block_samples: u32,
    flags: u32,
    crc: u32,
) -> Result<(), CodecError> {
    let mut hdr = [0u8; 32];
    hdr[0..4].copy_from_slice(b"wvpk");
    hdr[4..8].copy_from_slice(&ck_size.to_le_bytes());
    hdr[8..10].copy_from_slice(&WV_VERSION_5.to_le_bytes());
    hdr[10] = block_index_u8;
    hdr[11] = total_samples_u8;
    hdr[12..16].copy_from_slice(&total_samples.to_le_bytes());
    hdr[16..20].copy_from_slice(&block_index.to_le_bytes());
    hdr[20..24].copy_from_slice(&block_samples.to_le_bytes());
    hdr[24..28].copy_from_slice(&flags.to_le_bytes());
    hdr[28..32].copy_from_slice(&crc.to_le_bytes());
    writer
        .write_all(&hdr)
        .map_err(|e| CodecError::io(format!("write WavPack header: {e}")))
}

fn append_subblock(dst: &mut Vec<u8>, sub_id: u8, payload: &[u8]) {
    let is_odd = payload.len() % 2 == 1;
    let words = payload.len().div_ceil(2);
    let odd_flag = if is_odd { 0x40 } else { 0 };
    if words <= 255 {
        dst.push((sub_id & 0x3F) | odd_flag);
        dst.push(words as u8);
    } else {
        dst.push((sub_id & 0x3F) | odd_flag | 0x80);
        let le = (words as u32).to_le_bytes();
        dst.extend_from_slice(&le[..3]);
    }
    dst.extend_from_slice(payload);
    if is_odd {
        dst.push(0);
    }
}

fn encode_le_trimmed(val: u32) -> Vec<u8> {
    let bytes = val.to_le_bytes();
    let mut len = 4;
    while len > 1 && bytes[len - 1] == 0 {
        len -= 1;
    }
    bytes[..len].to_vec()
}

pub(crate) fn wavpack_dsd_crc(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = crc.wrapping_mul(3).wrapping_add(u32::from(b));
    }
    crc
}

fn encode_dsd_mode0(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + data.len());
    out.push(0); // rate_shift
    out.push(0x00); // mode 0x00 raw
    out.extend_from_slice(data);
    out
}

fn encode_dsd_mode1(data: &[u8], channels: usize, history_bits: u8) -> Vec<u8> {
    let bins = 1usize << history_bits;
    let mask = bins - 1;
    let mut hist = vec![[0u32; 256]; bins];
    let mut prev = vec![0u8; channels];

    for frame in data.chunks_exact(channels) {
        for (ch, &b) in frame.iter().enumerate() {
            let h = usize::from(prev[ch]) & mask;
            hist[h][usize::from(b)] += 1;
            prev[ch] = b;
        }
    }

    let mut probs = vec![[0u8; 256]; bins];
    let mut cum = vec![[0u32; 256]; bins];
    let mut totals = vec![0u32; bins];

    for h in 0..bins {
        let tot_h: u32 = hist[h].iter().sum();
        if tot_h == 0 {
            probs[h].fill(1);
        } else {
            let max_c = hist[h].iter().copied().max().unwrap_or(1);
            let mut sum = 0u32;
            for i in 0..256 {
                let c = hist[h][i];
                if c > 0 {
                    let mut v = (u64::from(c) * u64::from(WV_MODE1_MAX_TOTAL)) / u64::from(tot_h);
                    if u64::from(max_c) * u64::from(WV_MODE1_MAX_TOTAL) > 255 * u64::from(tot_h) {
                        v = (u64::from(c) * 255) / u64::from(max_c);
                    }
                    let clamped = v.clamp(1, 255) as u8;
                    probs[h][i] = clamped;
                    sum += u32::from(clamped);
                }
            }
            while sum > WV_MODE1_HARD_LIMIT {
                if let Some((idx, _)) = probs[h].iter().enumerate().max_by_key(|&(_, &v)| v) {
                    if probs[h][idx] > 1 {
                        probs[h][idx] -= 1;
                        sum -= 1;
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        let mut s = 0u32;
        for i in 0..256 {
            cum[h][i] = s;
            s += u32::from(probs[h][i]);
        }
        totals[h] = s;
    }

    let mut out = Vec::with_capacity(4 + bins * 256 + data.len());
    out.push(0); // rate_shift
    out.push(0x01); // mode 0x01 fast
    out.push(history_bits);
    out.push(0xFF); // max_probability = 0xFF (uncompressed 256-byte tables)
    for row in &probs {
        out.extend_from_slice(row);
    }

    let mut low = 0u32;
    let mut high = 0xFFFF_FFFFu32;
    prev.fill(0);
    for frame in data.chunks_exact(channels) {
        for (ch, &b) in frame.iter().enumerate() {
            let h = usize::from(prev[ch]) & mask;
            prev[ch] = b;
            let total = totals[h];
            let mut mult = (high - low) / total;
            if mult == 0 {
                out.extend_from_slice(&low.to_be_bytes());
                low = 0;
                high = 0xFFFF_FFFF;
                mult = (high - low) / total;
            }
            let idx = usize::from(b);
            low = low.wrapping_add(cum[h][idx].wrapping_mul(mult));
            high = low
                .wrapping_add(u32::from(probs[h][idx]).wrapping_mul(mult))
                .wrapping_sub(1);
            while (low >> 24) == (high >> 24) {
                out.push((high >> 24) as u8);
                low <<= 8;
                high = (high << 8) | 0xFF;
            }
        }
    }
    out.extend_from_slice(&low.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::buffer::LogicalTrackSource;
    use crate::dsf::open_dsf;
    use crate::encoder::{open_dsf_encoder, open_wavpack_dsd_encoder};
    use crate::wavpack_dsd::{open_wavpack_dsd, probe_wavpack_dsd_header};

    fn temp_path(tag: &str, ext: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("rv_codec_test_{tag}_{nanos}.{ext}"))
    }

    #[test]
    fn dsf_and_wavpack_dsd_encoders_roundtrip_1bit_dsd64_bit_identically_and_pass_taglib_dsd_probe()
    {
        let spec = AudioStreamSpec {
            sample_rate: 2_822_400,
            channels: 2,
            bits_per_sample: Some(1),
            sample_format: AudioSampleFormat::Dsd1,
        };
        // Mix of 0x69 silence + modulated pattern across >1 DSF block (5000 byte-frames = 40,000 1-bit frames)
        let mut dsd_bytes = Vec::with_capacity(5000 * 2);
        for f in 0..5000usize {
            if f < 1000 {
                dsd_bytes.push(0x69);
                dsd_bytes.push(0x96);
            } else {
                dsd_bytes.push((0x55 ^ (f & 0x0F)) as u8);
                dsd_bytes.push((0xAA ^ ((f * 3) & 0x1F)) as u8);
            }
        }

        // 1) DSF round-trip
        let dsf_path = temp_path("dsd64_rt", "dsf");
        let mut dsf_enc = open_dsf_encoder(&dsf_path, spec.clone()).expect("open dsf encoder");
        dsf_enc
            .write_block(&SampleBuffer::Dsd(dsd_bytes.clone()))
            .expect("write dsf");
        let dsf_sum = dsf_enc.finalize().expect("finalize dsf");
        assert_eq!(dsf_sum.total_frames, 5000 * 8);

        let mut dsf_dec =
            open_dsf(&LogicalTrackSource::from_path(dsf_path.clone())).expect("open dsf");
        assert_eq!(dsf_dec.spec(), &spec);
        assert_eq!(dsf_dec.total_frames(), Some(5000 * 8));
        let mut dsf_out = Vec::new();
        let mut buf = SampleBuffer::Dsd(Vec::new());
        while dsf_dec.read_chunk(&mut buf).expect("dsf next") > 0 {
            if let SampleBuffer::Dsd(v) = &buf {
                dsf_out.extend_from_slice(v);
            }
        }
        assert_eq!(dsf_out, dsd_bytes);
        let _ = fs::remove_file(&dsf_path);

        // 2) WavPack DSD round-trip (probe + pure-Rust decoder + optional FFmpeg verify)
        let wv_path = temp_path("dsd64_rt", "wv");
        let mut wv_enc =
            open_wavpack_dsd_encoder(&wv_path, spec.clone()).expect("open wv dsd encoder");
        wv_enc
            .write_block(&SampleBuffer::Dsd(dsd_bytes.clone()))
            .expect("write wv dsd");
        let wv_sum = wv_enc.finalize().expect("finalize wv dsd");
        assert_eq!(wv_sum.total_frames, 5000 * 8);

        let info = probe_wavpack_dsd_header(&wv_path)
            .expect("probe wv dsd")
            .expect("must detect WV_DSD_FLAG");
        assert_eq!(info.sample_rate_hz, 2_822_400);
        assert_eq!(info.channels, 2);
        assert_eq!(info.total_byte_frames, Some(5000));

        let mut wv_dec =
            open_wavpack_dsd(&LogicalTrackSource::from_path(wv_path.clone())).expect("open wv dsd");
        assert_eq!(wv_dec.spec(), &spec);
        assert_eq!(wv_dec.total_frames(), Some(5000 * 8));
        let mut wv_out = Vec::new();
        let mut buf2 = SampleBuffer::Dsd(Vec::new());
        while wv_dec.read_chunk(&mut buf2).expect("wv next") > 0 {
            if let SampleBuffer::Dsd(v) = &buf2 {
                wv_out.extend_from_slice(v);
            }
        }
        assert_eq!(wv_out, dsd_bytes);

        let ffmpeg_bin = [
            "/opt/homebrew/bin/ffmpeg",
            "/usr/local/bin/ffmpeg",
            "/usr/bin/ffmpeg",
        ]
        .into_iter()
        .find(|p| std::path::Path::new(p).is_file())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("PATH").and_then(|paths| {
                std::env::split_paths(&paths)
                    .map(|d| d.join("ffmpeg"))
                    .find(|p| p.is_file())
            })
        });
        if let Some(ffmpeg) = ffmpeg_bin {
            let out = Command::new(ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(&wv_path)
                .args(["-f", "null", "-"])
                .output()
                .expect("run ffmpeg");
            assert!(
                out.status.success(),
                "ffmpeg failed on encoded WavPack DSD: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                out.stderr.is_empty()
                    || !String::from_utf8_lossy(&out.stderr).contains("CRC error"),
                "ffmpeg reported CRC/MD5 error: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        let _ = fs::remove_file(&wv_path);
    }
}
