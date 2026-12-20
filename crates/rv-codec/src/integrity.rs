//! Lossless container checksum extraction and canonical raw-audio MD5 verification.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use md5::{Digest, Md5};
use rv_core::AudioSampleFormat;

use crate::buffer::SampleBuffer;

const WV_MD5_FLAG: u32 = 0x1000_0000;
const ID_MD5_CHECKSUM: u8 = 0x29;
const MAX_WAVPACK_BLOCK_SCAN: usize = 2_000_000;
const MAX_WAVPACK_SUBBLOCK_BODY_BYTES: usize = 64 * 1024 * 1024;
const HASH_CHUNK_BYTES: usize = 3072; // Divisible by 2, 3, and 4 bytes.

/// Extracts the expected 16-byte raw-audio MD5 digest embedded in a lossless container, if present
/// and non-zero.
///
/// Supports:
/// - **FLAC** (`fLaC`, optionally preceded by an ID3v2 tag): `STREAMINFO` bytes `18..34`.
/// - **WavPack** (`wvpk`): `ID_MD5_CHECKSUM` (`0x29`) metadata subblock across blocks.
pub fn read_expected_container_md5(path: &Path) -> Option<[u8; 16]> {
    let file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let mut reader = BufReader::new(file);

    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic).ok()?;

    if magic.starts_with(b"ID3") {
        // ID3v2 header is 10 bytes: "ID3" (3) + version (2) + flags (1) + syncsafe size (4).
        let mut rest = [0u8; 6];
        reader.read_exact(&mut rest).ok()?;
        let flags = rest[1];
        let tag_size = (u64::from(rest[2] & 0x7F) << 21)
            | (u64::from(rest[3] & 0x7F) << 14)
            | (u64::from(rest[4] & 0x7F) << 7)
            | u64::from(rest[5] & 0x7F);
        let footer = if (flags & 0x10) != 0 { 10 } else { 0 };
        let offset = 10u64.checked_add(tag_size)?.checked_add(footer)?;
        if offset + 4 > file_len {
            return None;
        }
        reader.seek(SeekFrom::Start(offset)).ok()?;
        reader.read_exact(&mut magic).ok()?;
    }

    if &magic == b"fLaC" {
        return read_flac_streaminfo_md5(&mut reader);
    }

    if &magic == b"wvpk" {
        return read_wavpack_md5(&mut reader, file_len);
    }

    None
}

fn read_flac_streaminfo_md5<R: Read>(reader: &mut R) -> Option<[u8; 16]> {
    let mut blk_hdr = [0u8; 4];
    reader.read_exact(&mut blk_hdr).ok()?;
    let block_type = blk_hdr[0] & 0x7F;
    let block_len = u32::from_be_bytes([0, blk_hdr[1], blk_hdr[2], blk_hdr[3]]);
    if block_type != 0 || block_len < 34 {
        return None;
    }

    let mut streaminfo = [0u8; 34];
    reader.read_exact(&mut streaminfo).ok()?;
    let md5: [u8; 16] = streaminfo[18..34].try_into().ok()?;
    is_non_zero_md5(&md5).then_some(md5)
}

#[derive(Debug, Clone, Copy)]
struct WvBlockMeta {
    offset: u64,
    body_len: usize,
    block_samples: u32,
    flags: u32,
}

fn read_wavpack_md5<R: Read + Seek>(reader: &mut R, file_len: u64) -> Option<[u8; 16]> {
    let mut blocks = Vec::new();
    let mut pos = 0u64;
    let mut hdr = [0u8; 32];

    for _ in 0..MAX_WAVPACK_BLOCK_SCAN {
        if pos + 32 > file_len {
            break;
        }
        reader.seek(SeekFrom::Start(pos)).ok()?;
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        if &hdr[0..4] != b"wvpk" {
            break;
        }
        let ck_size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        if ck_size < 24 {
            break;
        }
        let version = u16::from_le_bytes([hdr[8], hdr[9]]);
        if !(0x0402..=0x04FF).contains(&version) {
            break;
        }
        let Some(next) = pos
            .checked_add(8)
            .and_then(|v| v.checked_add(u64::from(ck_size)))
        else {
            break;
        };
        if next > file_len {
            break;
        }
        let block_samples = u32::from_le_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]);
        let flags = u32::from_le_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]);
        let body_len = (ck_size - 24) as usize;
        blocks.push(WvBlockMeta {
            offset: pos,
            body_len,
            block_samples,
            flags,
        });
        pos = next;
    }

    // Check likely MD5-bearing blocks first (trailing/zero-sample or WV_MD5_FLAG) in reverse order,
    // since WavPack places ID_MD5_CHECKSUM at the end of the stream.
    for blk in blocks
        .iter()
        .rev()
        .filter(|b| b.block_samples == 0 || (b.flags & WV_MD5_FLAG) != 0)
    {
        if let Some(md5) = scan_wv_block_for_md5(reader, *blk) {
            return Some(md5);
        }
    }

    // Fallback: inspect any remaining blocks that lacked WV_MD5_FLAG in reverse order.
    for blk in blocks
        .iter()
        .rev()
        .filter(|b| b.block_samples != 0 && (b.flags & WV_MD5_FLAG) == 0)
    {
        if let Some(md5) = scan_wv_block_for_md5(reader, *blk) {
            return Some(md5);
        }
    }

    None
}

fn scan_wv_block_for_md5<R: Read + Seek>(reader: &mut R, blk: WvBlockMeta) -> Option<[u8; 16]> {
    if blk.body_len == 0 || blk.body_len > MAX_WAVPACK_SUBBLOCK_BODY_BYTES {
        return None;
    }
    reader.seek(SeekFrom::Start(blk.offset + 32)).ok()?;
    let mut body = vec![0u8; blk.body_len];
    reader.read_exact(&mut body).ok()?;

    let mut pos = 0usize;
    while pos + 2 <= body.len() {
        let id_byte = body[pos];
        let sub_id = id_byte & 0x3F;
        let is_odd = (id_byte & 0x40) != 0;
        let is_large = (id_byte & 0x80) != 0;

        let (words, hdr_len) = if is_large {
            if pos + 4 > body.len() {
                return None;
            }
            let w = (u32::from_le_bytes([0, body[pos + 1], body[pos + 2], body[pos + 3]]) >> 8)
                as usize;
            (w, 4usize)
        } else {
            (usize::from(body[pos + 1]), 2usize)
        };

        let byte_words = words.checked_mul(2)?;
        let end = pos.checked_add(hdr_len)?.checked_add(byte_words)?;
        if end > body.len() {
            return None;
        }
        let payload_len = if is_odd {
            byte_words.checked_sub(1)?
        } else {
            byte_words
        };
        if sub_id == ID_MD5_CHECKSUM && payload_len == 16 {
            let payload = &body[pos + hdr_len..pos + hdr_len + 16];
            let md5: [u8; 16] = payload.try_into().ok()?;
            if is_non_zero_md5(&md5) {
                return Some(md5);
            }
        }
        pos = end;
    }

    None
}

#[inline]
fn is_non_zero_md5(digest: &[u8; 16]) -> bool {
    digest.iter().any(|&b| b != 0)
}

/// Incremental MD5 hasher over canonical little-endian signed integer PCM bytes (FLAC / WavPack)
/// or canonical MSB-first byte-interleaved 1-bit DSD bytes (WavPack DSD).
#[derive(Debug, Clone)]
pub struct RawAudioMd5Hasher {
    format: AudioSampleFormat,
    bits_per_sample: Option<u8>,
    hasher: Md5,
}

impl RawAudioMd5Hasher {
    /// Creates a new [`RawAudioMd5Hasher`] for `format` and optional container `bits_per_sample`.
    pub fn new(format: AudioSampleFormat, bits_per_sample: Option<u8>) -> Self {
        Self {
            format,
            bits_per_sample,
            hasher: Md5::new(),
        }
    }

    /// Configured stream sample format.
    pub const fn format(&self) -> AudioSampleFormat {
        self.format
    }

    /// Feeds one decoded [`SampleBuffer`] into the MD5 digest in canonical container byte order.
    pub fn update_sample_buffer(&mut self, buf: &SampleBuffer) {
        let mut scratch = [0u8; HASH_CHUNK_BYTES];
        match buf {
            SampleBuffer::S16(samples) => match self.bits_per_sample {
                Some(1..=8) => {
                    let mut len = 0usize;
                    for &s in samples {
                        scratch[len] = (s >> 8) as i8 as u8;
                        len += 1;
                        if len == scratch.len() {
                            self.hasher.update(scratch);
                            len = 0;
                        }
                    }
                    if len > 0 {
                        self.hasher.update(&scratch[..len]);
                    }
                }
                Some(bps @ 9..=15) => {
                    let shift = 16 - bps;
                    let mut len = 0usize;
                    for &s in samples {
                        let le = (s >> shift).to_le_bytes();
                        scratch[len..len + 2].copy_from_slice(&le);
                        len += 2;
                        if len == scratch.len() {
                            self.hasher.update(scratch);
                            len = 0;
                        }
                    }
                    if len > 0 {
                        self.hasher.update(&scratch[..len]);
                    }
                }
                _ => {
                    let mut len = 0usize;
                    for &s in samples {
                        let le = s.to_le_bytes();
                        scratch[len..len + 2].copy_from_slice(&le);
                        len += 2;
                        if len == scratch.len() {
                            self.hasher.update(scratch);
                            len = 0;
                        }
                    }
                    if len > 0 {
                        self.hasher.update(&scratch[..len]);
                    }
                }
            },
            SampleBuffer::S24(samples) => {
                let shift = match self.bits_per_sample {
                    Some(bps @ 17..=23) => 24 - bps,
                    _ => 0,
                };
                let mut len = 0usize;
                for &s in samples {
                    let shifted = if shift > 0 { s >> shift } else { s };
                    let clamped = shifted.clamp(-8_388_608, 8_388_607);
                    let le = clamped.to_le_bytes();
                    scratch[len..len + 3].copy_from_slice(&le[..3]);
                    len += 3;
                    if len == scratch.len() {
                        self.hasher.update(scratch);
                        len = 0;
                    }
                }
                if len > 0 {
                    self.hasher.update(&scratch[..len]);
                }
            }
            SampleBuffer::S32(samples) => {
                let mut len = 0usize;
                for &s in samples {
                    let le = s.to_le_bytes();
                    scratch[len..len + 4].copy_from_slice(&le);
                    len += 4;
                    if len == scratch.len() {
                        self.hasher.update(scratch);
                        len = 0;
                    }
                }
                if len > 0 {
                    self.hasher.update(&scratch[..len]);
                }
            }
            SampleBuffer::F32(samples) => {
                let mut len = 0usize;
                for &s in samples {
                    let le = s.to_le_bytes();
                    scratch[len..len + 4].copy_from_slice(&le);
                    len += 4;
                    if len == scratch.len() {
                        self.hasher.update(scratch);
                        len = 0;
                    }
                }
                if len > 0 {
                    self.hasher.update(&scratch[..len]);
                }
            }
            SampleBuffer::F64(samples) => {
                let mut len = 0usize;
                for &s in samples {
                    let le = s.to_le_bytes();
                    scratch[len..len + 8].copy_from_slice(&le);
                    len += 8;
                    if len == scratch.len() {
                        self.hasher.update(scratch);
                        len = 0;
                    }
                }
                if len > 0 {
                    self.hasher.update(&scratch[..len]);
                }
            }
            SampleBuffer::Dsd(bytes) => {
                self.hasher.update(bytes);
            }
        }
    }

    /// Finalizes and returns the 16-byte MD5 digest.
    pub fn finalize(self) -> [u8; 16] {
        self.hasher.finalize().into()
    }

    /// Formats a 16-byte MD5 digest as a 32-character lowercase hexadecimal string.
    pub fn format_hex(digest: &[u8; 16]) -> String {
        let mut out = String::with_capacity(32);
        for &b in digest {
            use std::fmt::Write as _;
            let _ = write!(out, "{b:02x}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rv_core::AudioStreamSpec;

    use super::*;
    use crate::buffer::LogicalTrackSource;
    use crate::encoder::{open_flac_encoder, open_wavpack_dsd_encoder};
    use crate::registry::{CodecOpenOptions, DecoderRegistry};

    #[test]
    fn integrity_verifies_flac_s24_and_wavpack_dsd64_md5_and_catches_1byte_corruption() {
        let dir = tempfile::tempdir().expect("tempdir");

        // 1) 24-bit FLAC round-trip MD5 verification + 1-byte corruption detection.
        let flac_path = dir.path().join("s24_integrity.flac");
        let flac_spec = AudioStreamSpec {
            sample_rate: 96_000,
            channels: 2,
            bits_per_sample: Some(24),
            sample_format: AudioSampleFormat::S24,
        };
        let mut flac_samples = Vec::with_capacity(6000 * 2);
        for i in 0..6000i32 {
            flac_samples.push(((i * 19_423) % 7_500_000) - 3_750_000);
            flac_samples.push(-((i * 13_711) % 7_500_000) + 1_250_000);
        }
        let mut flac_enc = open_flac_encoder(&flac_path, flac_spec.clone(), 5).expect("open flac");
        flac_enc
            .write_block(&SampleBuffer::S24(flac_samples))
            .expect("write flac");
        flac_enc.finalize().expect("finalize flac");

        let expected_flac_md5 =
            read_expected_container_md5(&flac_path).expect("expected FLAC STREAMINFO MD5");
        let mut dec = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&flac_path),
            &CodecOpenOptions::default(),
        )
        .expect("open flac");
        let mut hasher = RawAudioMd5Hasher::new(
            dec.decoder.spec().sample_format,
            dec.decoder.spec().bits_per_sample,
        );
        let mut buf = SampleBuffer::S24(Vec::new());
        while dec.decoder.read_chunk(&mut buf).expect("read flac") > 0 {
            hasher.update_sample_buffer(&buf);
        }
        let actual_flac_md5 = hasher.finalize();
        assert_eq!(actual_flac_md5, expected_flac_md5);
        assert_eq!(RawAudioMd5Hasher::format_hex(&actual_flac_md5).len(), 32);

        // Corrupt 1 audio frame byte inside the FLAC file (after 8KB padding).
        let corrupt_flac_path = dir.path().join("s24_corrupt_frame.flac");
        let mut flac_bytes = fs::read(&flac_path).expect("read flac bytes");
        let corrupt_offset = flac_bytes.len() - 12;
        flac_bytes[corrupt_offset] ^= 0x01;
        fs::write(&corrupt_flac_path, &flac_bytes).expect("write corrupt flac");

        let corrupt_expected =
            read_expected_container_md5(&corrupt_flac_path).expect("corrupt expected md5");
        assert_eq!(corrupt_expected, expected_flac_md5);
        match DecoderRegistry::open(
            &LogicalTrackSource::from_path(&corrupt_flac_path),
            &CodecOpenOptions::default(),
        ) {
            Err(_) => {}
            Ok(mut dec_corrupt) => {
                let mut corrupt_hasher = RawAudioMd5Hasher::new(
                    dec_corrupt.decoder.spec().sample_format,
                    dec_corrupt.decoder.spec().bits_per_sample,
                );
                let mut corrupt_decode_err = false;
                loop {
                    match dec_corrupt.decoder.read_chunk(&mut buf) {
                        Ok(0) => break,
                        Ok(_) => corrupt_hasher.update_sample_buffer(&buf),
                        Err(_) => {
                            corrupt_decode_err = true;
                            break;
                        }
                    }
                }
                if !corrupt_decode_err {
                    assert_ne!(corrupt_hasher.finalize(), corrupt_expected);
                }
            }
        }

        // Also verify 1-byte MD5 header tampering triggers direct MD5 mismatch without decode error.
        let tampered_md5_path = dir.path().join("s24_tampered_md5.flac");
        let mut tampered_bytes = fs::read(&flac_path).expect("read flac bytes");
        tampered_bytes[26] ^= 0xFF; // STREAMINFO MD5 byte 0 at offset 8 + 18 = 26
        fs::write(&tampered_md5_path, &tampered_bytes).expect("write tampered flac");
        let tampered_expected =
            read_expected_container_md5(&tampered_md5_path).expect("tampered expected md5");
        assert_ne!(tampered_expected, actual_flac_md5);

        // 2) DSD64 WavPack round-trip MD5 verification + 1-byte corruption detection.
        let wv_path = dir.path().join("dsd64_integrity.wv");
        let wv_spec = AudioStreamSpec {
            sample_rate: 2_822_400,
            channels: 2,
            bits_per_sample: Some(1),
            sample_format: AudioSampleFormat::Dsd1,
        };
        let mut dsd_bytes = Vec::with_capacity(4096 * 2);
        for f in 0..4096usize {
            dsd_bytes.push((0x69 ^ (f & 0x3F)) as u8);
            dsd_bytes.push((0x96 ^ ((f * 7) & 0x3F)) as u8);
        }
        let mut wv_enc = open_wavpack_dsd_encoder(&wv_path, wv_spec).expect("open wv dsd");
        wv_enc
            .write_block(&SampleBuffer::Dsd(dsd_bytes))
            .expect("write wv dsd");
        wv_enc.finalize().expect("finalize wv dsd");

        let expected_wv_md5 =
            read_expected_container_md5(&wv_path).expect("expected WavPack ID_MD5_CHECKSUM");
        let mut wv_dec = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&wv_path),
            &CodecOpenOptions::default(),
        )
        .expect("open wv dsd");
        let mut wv_hasher = RawAudioMd5Hasher::new(
            wv_dec.decoder.spec().sample_format,
            wv_dec.decoder.spec().bits_per_sample,
        );
        let mut wv_buf = SampleBuffer::Dsd(Vec::new());
        while wv_dec.decoder.read_chunk(&mut wv_buf).expect("read wv dsd") > 0 {
            wv_hasher.update_sample_buffer(&wv_buf);
        }
        let actual_wv_md5 = wv_hasher.finalize();
        assert_eq!(actual_wv_md5, expected_wv_md5);

        // Corrupt 1 audio frame byte inside the WavPack DSD payload (before trailing MD5 block).
        let corrupt_wv_path = dir.path().join("dsd64_corrupt_frame.wv");
        let mut wv_bytes = fs::read(&wv_path).expect("read wv bytes");
        // Trailing MD5 block is 32 + 20 = 52 bytes; flip 1 byte in the preceding audio block payload.
        let wv_audio_corrupt_offset = wv_bytes.len() - 60;
        wv_bytes[wv_audio_corrupt_offset] ^= 0x01;
        fs::write(&corrupt_wv_path, &wv_bytes).expect("write corrupt wv");

        let corrupt_wv_expected =
            read_expected_container_md5(&corrupt_wv_path).expect("corrupt wv md5");
        assert_eq!(corrupt_wv_expected, expected_wv_md5);
        match DecoderRegistry::open(
            &LogicalTrackSource::from_path(&corrupt_wv_path),
            &CodecOpenOptions::default(),
        ) {
            Err(_) => {}
            Ok(mut wv_dec_corrupt) => {
                let mut wv_corrupt_hasher = RawAudioMd5Hasher::new(
                    wv_dec_corrupt.decoder.spec().sample_format,
                    wv_dec_corrupt.decoder.spec().bits_per_sample,
                );
                let mut wv_decode_err = false;
                loop {
                    match wv_dec_corrupt.decoder.read_chunk(&mut wv_buf) {
                        Ok(0) => break,
                        Ok(_) => wv_corrupt_hasher.update_sample_buffer(&wv_buf),
                        Err(_) => {
                            wv_decode_err = true;
                            break;
                        }
                    }
                }
                if !wv_decode_err {
                    assert_ne!(wv_corrupt_hasher.finalize(), corrupt_wv_expected);
                }
            }
        }

        // Also verify 1-byte ID_MD5_CHECKSUM tampering in WavPack yields MD5 mismatch.
        let tampered_wv_path = dir.path().join("dsd64_tampered_md5.wv");
        let mut tampered_wv_bytes = fs::read(&wv_path).expect("read wv bytes");
        let last = tampered_wv_bytes.len() - 1;
        tampered_wv_bytes[last] ^= 0xFF;
        fs::write(&tampered_wv_path, &tampered_wv_bytes).expect("write tampered wv");
        let tampered_wv_expected =
            read_expected_container_md5(&tampered_wv_path).expect("tampered wv md5");
        assert_ne!(tampered_wv_expected, actual_wv_md5);
    }
}
