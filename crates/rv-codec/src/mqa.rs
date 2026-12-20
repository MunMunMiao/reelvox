//! Read-only MQA stream identification from container tags and 24-bit stereo LSB XOR syncwords.
//!
//! This module is strictly read-only: it never modifies decoded PCM samples and never performs
//! MQA Core unfolding.

use std::collections::BTreeMap;

use rv_core::{MqaStreamInfo, MqaVariant};

const MQA_SYNCWORD_36: u64 = 0xbe0498c88;
const MQA_SYNCWORD_MASK_36: u64 = (1_u64 << 36) - 1;
const MAX_MQA_SCAN_FRAMES: usize = 8192;
const CANDIDATE_BIT_POSITIONS: usize = 9; // bits 0..=8 of 24-bit signed PCM

/// Detects MQA / MQA Studio metadata non-destructively from container tags and/or the first
/// `8192` stereo 24-bit PCM frames (`channels == 2`).
pub fn detect_mqa_from_tags_and_s24_frames(
    tags: Option<&BTreeMap<String, Vec<String>>>,
    interleaved_s24: &[i32],
    channels: u16,
    sample_rate: u32,
) -> Option<MqaStreamInfo> {
    let tag_hint = detect_from_tags(tags);

    if channels == 2 && sample_rate > 0 {
        let frame_count = (interleaved_s24.len() / 2).min(MAX_MQA_SCAN_FRAMES);
        if let Some(mut info) = scan_s24_stereo_syncword(&interleaved_s24[..frame_count * 2]) {
            if let Some(hint) = tag_hint {
                if info.original_sample_rate.is_none() {
                    info.original_sample_rate = hint.original_sample_rate;
                }
                if hint.variant == MqaVariant::MqaStudio {
                    info.variant = MqaVariant::MqaStudio;
                }
            }
            return Some(info);
        }
    }

    tag_hint
}

fn scan_s24_stereo_syncword(interleaved_s24: &[i32]) -> Option<MqaStreamInfo> {
    let frame_count = interleaved_s24.len() / 2;
    if frame_count < 36 {
        return None;
    }

    let mut acc = [0_u64; CANDIDATE_BIT_POSITIONS];
    for frame_idx in 0..frame_count {
        let l = interleaved_s24[frame_idx * 2];
        let r = interleaved_s24[frame_idx * 2 + 1];
        let xor_val = (l ^ r) as u32;

        // Scan highest candidate bit positions first (bit 8 = 16-bit MQA position down to bit 0).
        for bit_pos in (0..CANDIDATE_BIT_POSITIONS).rev() {
            let bit = u64::from((xor_val >> bit_pos) & 1);
            acc[bit_pos] = ((acc[bit_pos] << 1) | bit) & MQA_SYNCWORD_MASK_36;
            if frame_idx >= 35 && acc[bit_pos] == MQA_SYNCWORD_36 {
                return Some(parse_header_after_sync(
                    interleaved_s24,
                    frame_idx + 1,
                    bit_pos,
                ));
            }
        }
    }

    None
}

fn parse_header_after_sync(
    interleaved_s24: &[i32],
    start_frame: usize,
    bit_pos: usize,
) -> MqaStreamInfo {
    let total_frames = interleaved_s24.len() / 2;
    let read_bits = |offset: usize, count: usize| -> Option<u32> {
        let end = start_frame.checked_add(offset)?.checked_add(count)?;
        if end > total_frames {
            return None;
        }
        let mut val = 0_u32;
        for idx in (start_frame + offset)..end {
            let xor_val = (interleaved_s24[idx * 2] ^ interleaved_s24[idx * 2 + 1]) as u32;
            let bit = (xor_val >> bit_pos) & 1;
            val = (val << 1) | bit;
        }
        Some(val)
    };

    // After 36-bit syncword: 3 header bits, 4-bit ORFS code, 5-bit provenance (non-zero => Studio).
    let orfs = read_bits(3, 4);
    let provenance = read_bits(7, 5);
    let original_sample_rate = orfs.and_then(decode_mqa_orfs);
    let variant = if provenance.is_some_and(|p| p != 0) {
        MqaVariant::MqaStudio
    } else {
        MqaVariant::Mqa
    };

    MqaStreamInfo {
        variant,
        original_sample_rate,
    }
}

const fn decode_mqa_orfs(code: u32) -> Option<u32> {
    let base = if (code & 1) == 1 { 48_000 } else { 44_100 };
    let mult_exp = (code >> 1) & 0x7;
    if mult_exp <= 4 {
        Some(base << mult_exp)
    } else {
        None
    }
}

fn detect_from_tags(tags: Option<&BTreeMap<String, Vec<String>>>) -> Option<MqaStreamInfo> {
    let tags = tags?;
    let mut mqa_encoder_val: Option<&str> = None;
    let mut orig_rate: Option<u32> = None;

    for (key, vals) in tags {
        let Some(first) = vals
            .iter()
            .map(String::as_str)
            .find(|s| !s.trim().is_empty())
        else {
            continue;
        };
        if key.eq_ignore_ascii_case("MQAENCODER") {
            mqa_encoder_val = Some(first);
        } else if key.eq_ignore_ascii_case("ENCODER") && first.to_ascii_lowercase().contains("mqa")
        {
            mqa_encoder_val.get_or_insert(first);
        } else if key.eq_ignore_ascii_case("ORIGINALSAMPLERATE")
            || key.eq_ignore_ascii_case("ORIGINAL_SAMPLE_RATE")
        {
            orig_rate = parse_sample_rate_tag(first);
        }
    }

    let enc = mqa_encoder_val?;
    let variant = if enc.to_ascii_lowercase().contains("studio") {
        MqaVariant::MqaStudio
    } else {
        MqaVariant::Mqa
    };

    Some(MqaStreamInfo {
        variant,
        original_sample_rate: orig_rate,
    })
}

fn parse_sample_rate_tag(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if let Ok(hz) = trimmed.parse::<u32>()
        && hz > 0
    {
        return Some(hz);
    }
    let digits: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if digits.contains('.') {
        let khz: f64 = digits.parse().ok()?;
        let hz = (khz * 1000.0).round();
        if hz.is_finite() && hz > 0.0 && hz <= f64::from(u32::MAX) {
            return Some(hz as u32);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_mqa_bits(
        frames: usize,
        bit_pos: usize,
        header_bits: u32,
        orfs: u32,
        provenance: u32,
    ) -> Vec<i32> {
        let mut pcm = Vec::with_capacity(frames * 2);
        for f in 0..frames {
            let base_l = ((f as i32 * 131) % 4096) << 10;
            let base_r = -base_l;
            pcm.push(base_l);
            pcm.push(base_r);
        }

        // Write 36-bit syncword + 3 header + 4 ORFS + 5 provenance starting at frame 100.
        let start = 100;
        let mut stream_bits = Vec::with_capacity(48);
        for b in (0..36).rev() {
            stream_bits.push(((MQA_SYNCWORD_36 >> b) & 1) as u32);
        }
        for b in (0..3).rev() {
            stream_bits.push((header_bits >> b) & 1);
        }
        for b in (0..4).rev() {
            stream_bits.push((orfs >> b) & 1);
        }
        for b in (0..5).rev() {
            stream_bits.push((provenance >> b) & 1);
        }

        for (offset, bit) in stream_bits.into_iter().enumerate() {
            let idx = (start + offset) * 2;
            let l = pcm[idx];
            let cur_r_bit = ((pcm[idx + 1] as u32) >> bit_pos) & 1;
            let desired_r_bit = (((l as u32) >> bit_pos) & 1) ^ bit;
            if cur_r_bit != desired_r_bit {
                pcm[idx + 1] ^= 1_i32 << bit_pos;
            }
        }
        pcm
    }

    #[test]
    fn detects_mqa_studio_352800_from_s24_lsb_xor_without_mutating_samples() {
        // ORFS = 6 (44100 << 3 = 352800), provenance = 0b01011 (Studio).
        let pcm = encode_mqa_bits(512, 8, 0b101, 6, 0b01011);
        let original_copy = pcm.clone();

        let info = detect_mqa_from_tags_and_s24_frames(None, &pcm, 2, 44_100)
            .expect("MQA Studio syncword detected");
        assert_eq!(
            info,
            MqaStreamInfo {
                variant: MqaVariant::MqaStudio,
                original_sample_rate: Some(352_800),
            }
        );
        assert_eq!(pcm, original_copy);
    }

    #[test]
    fn detects_standard_mqa_and_tag_fallback_and_ignores_plain_pcm() {
        // Standard MQA (provenance = 0), ORFS = 3 (48000 << 1 = 96000) at bit_pos 0.
        let pcm = encode_mqa_bits(512, 0, 0, 3, 0);
        let info = detect_mqa_from_tags_and_s24_frames(None, &pcm, 2, 48_000).unwrap();
        assert_eq!(
            info,
            MqaStreamInfo {
                variant: MqaVariant::Mqa,
                original_sample_rate: Some(96_000),
            }
        );

        // Plain stereo PCM returns None.
        let clean = vec![0x123400_i32; 1024];
        assert_eq!(
            detect_mqa_from_tags_and_s24_frames(None, &clean, 2, 44_100),
            None
        );

        // Tag-only fallback.
        let mut tags = BTreeMap::new();
        tags.insert("MQAENCODER".to_owned(), vec!["MQA Encode v1.1".to_owned()]);
        tags.insert("ORIGINALSAMPLERATE".to_owned(), vec!["192000".to_owned()]);
        assert_eq!(
            detect_mqa_from_tags_and_s24_frames(Some(&tags), &clean, 2, 48_000),
            Some(MqaStreamInfo {
                variant: MqaVariant::Mqa,
                original_sample_rate: Some(192_000),
            })
        );
    }
}
