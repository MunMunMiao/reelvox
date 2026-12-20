//! Zero-allocation DSD over PCM (DoP v1.1) packer and silence generator.
//!
//! Consumes canonical MSB-first byte-interleaved 1-bit DSD streams (two DSD bytes per channel per
//! DoP frame = 16 DSD bits per channel, carrier rate `dsd_bit_rate / 16`) and maintains continuous
//! `0x05` / `0xFA` frame marker alternation across audio chunks, odd-byte tail padding, and DoP
//! silence frames (`0x056969` / `0xFA6969`).

/// Zero-DC 1-bit PDM silence byte (`0b0110_1001`: 4 ones, 4 zeros, zero net DC offset).
pub const DSD_SILENCE_BYTE: u8 = 0x69;

/// Hardware sample container alignment for packed 24-bit DoP words inside `u32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DopContainerFormat {
    /// 24-bit word right-aligned in the low 24 bits: `0x00_MM_B0_B1`.
    S24LsbInU32,
    /// 24-bit word left-aligned in the top 24 bits (CoreAudio/WASAPI/ALSA `S32` 24-in-32): `0xMM_B0_B1_00`.
    S24MsbInU32,
}

/// Stateful, zero-allocation DoP v1.1 packer.
#[derive(Debug, Clone)]
pub struct DopPacker {
    channels: u16,
    format: DopContainerFormat,
    marker_toggle: bool,
}

impl DopPacker {
    /// Creates a new DoP packer starting at the `0x05` even-frame marker.
    pub const fn new(channels: u16, format: DopContainerFormat) -> Self {
        Self {
            channels,
            format,
            marker_toggle: false,
        }
    }

    /// Configured channel count.
    #[inline]
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// Configured 32-bit container alignment.
    #[inline]
    pub const fn format(&self) -> DopContainerFormat {
        self.format
    }

    /// Resets the alternating `0x05` / `0xFA` marker phase back to `0x05`.
    pub const fn reset(&mut self) {
        self.marker_toggle = false;
    }

    #[inline(always)]
    const fn next_marker(&mut self) -> u8 {
        let marker = if self.marker_toggle { 0xFA } else { 0x05 };
        self.marker_toggle = !self.marker_toggle;
        marker
    }

    #[inline(always)]
    const fn pack_word(&self, marker: u8, b0: u8, b1: u8) -> u32 {
        match self.format {
            DopContainerFormat::S24LsbInU32 => {
                ((marker as u32) << 16) | ((b0 as u32) << 8) | (b1 as u32)
            }
            DopContainerFormat::S24MsbInU32 => {
                ((marker as u32) << 24) | ((b0 as u32) << 16) | ((b1 as u32) << 8)
            }
        }
    }

    /// Packs MSB-first byte-interleaved 1-bit DSD bytes into DoP `u32` words.
    ///
    /// Consumes 2 DSD byte-frames (`2 * channels` bytes) per DoP frame. If the input ends on an
    /// odd 1-byte-per-channel remainder and `out_words` has room for another frame, the low DSD
    /// byte (`b1`) is padded with [`DSD_SILENCE_BYTE`] (`0x69`, never `0x00`) to avoid injecting a
    /// negative DC step.
    ///
    /// Returns the number of DoP frames written (`frames * channels` words in `out_words`).
    pub fn pack_dsd_bytes(&mut self, msb_interleaved_dsd: &[u8], out_words: &mut [u32]) -> usize {
        let ch = usize::from(self.channels);
        if ch == 0 {
            return 0;
        }
        let byte_frames = msb_interleaved_dsd.len() / ch;
        let max_out_frames = out_words.len() / ch;
        if byte_frames == 0 || max_out_frames == 0 {
            return 0;
        }

        let full_pairs = (byte_frames / 2).min(max_out_frames);
        let has_odd_tail = (byte_frames % 2 == 1) && (full_pairs < max_out_frames);

        let mut out_iter = out_words.chunks_exact_mut(ch);
        for pair in msb_interleaved_dsd[..full_pairs * 2 * ch].chunks_exact(2 * ch) {
            let Some(out_frame) = out_iter.next() else {
                break;
            };
            let marker = self.next_marker();
            let (b0_slice, b1_slice) = pair.split_at(ch);
            for ((dst, &b0), &b1) in out_frame.iter_mut().zip(b0_slice).zip(b1_slice) {
                *dst = self.pack_word(marker, b0, b1);
            }
        }

        let mut written = full_pairs;
        if has_odd_tail && let Some(out_frame) = out_iter.next() {
            let tail_start = full_pairs * 2 * ch;
            let tail = &msb_interleaved_dsd[tail_start..tail_start + ch];
            let marker = self.next_marker();
            for (dst, &b0) in out_frame.iter_mut().zip(tail) {
                *dst = self.pack_word(marker, b0, DSD_SILENCE_BYTE);
            }
            written += 1;
        }

        written
    }

    /// Fills `frames` DoP silence frames (`0x056969` / `0xFA6969` aligned per
    /// [`DopContainerFormat`]) into `out_words`, preserving `marker_toggle` continuity so DACs
    /// maintain DoP lock across pauses, underruns, and rate-switch delays.
    pub fn fill_dop_silence(&mut self, out_words: &mut [u32], frames: usize) {
        let ch = usize::from(self.channels);
        if ch == 0 || frames == 0 {
            return;
        }
        let frames_to_write = frames.min(out_words.len() / ch);
        for out_frame in out_words[..frames_to_write * ch].chunks_exact_mut(ch) {
            let marker = self.next_marker();
            let word = self.pack_word(marker, DSD_SILENCE_BYTE, DSD_SILENCE_BYTE);
            out_frame.fill(word);
        }
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

    use super::*;

    #[test]
    fn dop_packer_alternates_0x05_0xfa_across_chunks_and_silence_and_pads_odd_tail_with_0x69() {
        let mut packer = DopPacker::new(2, DopContainerFormat::S24MsbInU32);
        let chunk_a = [0xAA, 0x55, 0x12, 0x34];
        let mut out_a = [0u32; 2];
        let mut silence_out = [0u32; 4];
        let odd_tail = [0xCC, 0x33];
        let mut out_tail = [0u32; 2];

        reset_violation_count();
        let (frames_a, frames_tail) = assert_no_alloc(|| {
            let fa = packer.pack_dsd_bytes(&chunk_a, &mut out_a);
            packer.fill_dop_silence(&mut silence_out, 2);
            let ft = packer.pack_dsd_bytes(&odd_tail, &mut out_tail);
            (fa, ft)
        });
        assert_eq!(violation_count(), 0);

        assert_eq!(frames_a, 1);
        assert_eq!(out_a, [0x05AA_1200, 0x0555_3400]);

        // Silence continues cleanly with 0xFA then 0x05, using 0x69 zero-DC PDM bytes.
        assert_eq!(
            silence_out,
            [0xFA69_6900, 0xFA69_6900, 0x0569_6900, 0x0569_6900]
        );

        // Odd 1-byte-per-channel tail continues at 0xFA and pads b1 with 0x69 (never 0x00).
        assert_eq!(frames_tail, 1);
        assert_eq!(out_tail, [0xFACC_6900, 0xFA33_6900]);

        // Also verify S24LsbInU32 layout and reset() behavior.
        let mut lsb_packer = DopPacker::new(2, DopContainerFormat::S24LsbInU32);
        let mut lsb_out = [0u32; 2];
        assert_eq!(lsb_packer.pack_dsd_bytes(&chunk_a, &mut lsb_out), 1);
        assert_eq!(lsb_out, [0x0005_AA12, 0x0005_5534]);

        let mut lsb_silence = [0u32; 2];
        lsb_packer.fill_dop_silence(&mut lsb_silence, 1);
        assert_eq!(lsb_silence, [0x00FA_6969, 0x00FA_6969]);

        lsb_packer.reset();
        lsb_packer.fill_dop_silence(&mut lsb_silence, 1);
        assert_eq!(lsb_silence, [0x0005_6969, 0x0005_6969]);
    }

    #[test]
    fn dop_packer_handles_sub_channel_remainder_and_multichannel_odd_lengths() {
        // Sub-channel partial input (< ch bytes) yields 0 frames without altering marker_toggle.
        let mut packer = DopPacker::new(2, DopContainerFormat::S24MsbInU32);
        let mut out = [0u32; 4];
        assert_eq!(packer.pack_dsd_bytes(&[0xAA], &mut out), 0);
        // Marker must still start at 0x05 after 0 emitted frames.
        assert_eq!(packer.pack_dsd_bytes(&[0xAA, 0x55], &mut out), 1);
        assert_eq!(out[..2], [0x05AA_6900, 0x0555_6900]);

        // 5-byte input on stereo: 1 full DoP frame (4 bytes) + 1 orphaned trailing byte (< ch) ignored.
        let mut out_five = [0u32; 4];
        assert_eq!(
            packer.pack_dsd_bytes(&[0x11, 0x22, 0x33, 0x44, 0xFF], &mut out_five),
            1
        );
        assert_eq!(out_five[..2], [0xFA11_3300, 0xFA22_4400]);

        // 6-channel DoP packing with odd byte-frame tail (18 bytes = 1 full 12B frame + 6B odd tail).
        let mut mc = DopPacker::new(6, DopContainerFormat::S24MsbInU32);
        let mut mc_in = Vec::with_capacity(18);
        for i in 0..18_u8 {
            mc_in.push(0x10 + i);
        }
        let mut mc_out = [0u32; 12];
        let frames = mc.pack_dsd_bytes(&mc_in, &mut mc_out);
        assert_eq!(frames, 2);
        for ch in 0..6 {
            assert_eq!(
                mc_out[ch],
                (0x05_u32 << 24) | (u32::from(mc_in[ch]) << 16) | (u32::from(mc_in[6 + ch]) << 8)
            );
            assert_eq!(
                mc_out[6 + ch],
                (0xFA_u32 << 24) | (u32::from(mc_in[12 + ch]) << 16) | (0x69_u32 << 8)
            );
        }
    }
}
