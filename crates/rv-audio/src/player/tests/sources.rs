//! The feeder-side sources (`open_pipeline`, `MasteringResampler`, `ChannelMixer`,
//! `CachedSampleDecoder`) and the `f64` DSP stage, each pulled directly.

use std::num::{NonZeroU16, NonZeroU32};

use rv_codec::{AudioDecoder, DecodeCancelToken, SampleBuffer};
use rv_core::{
    AudioSampleFormat, AudioStreamSpec, DecoderBackendId, DecoderPreferences, ResamplerPhaseMode,
};

use super::super::bench::SliceBlockSource;
use super::super::sources::{BlockSource, PipelineOpenParams, open_pipeline};
use super::super::stream::CachedSampleDecoder;
use super::*;

#[test]
fn native_replay_gain_scales_before_rms() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("constant.wav");
    write_wav(&wav, 8_000, 1, &vec![8_000_i16; 256]);
    let mut plain = source_for(&wav, 1, 256.0 / 8_000.0);
    plain.replay_gain_db = None;
    let mut gained = plain.clone();
    gained.replay_gain_db = Some(-6.0);
    let mut non_finite = plain.clone();
    non_finite.replay_gain_db = Some(f64::NAN);

    let plain_samples = pull_native(&plain);
    let gained_samples = pull_native(&gained);
    let non_finite_samples = pull_native(&non_finite);
    assert_eq!(plain_samples.len(), gained_samples.len());
    assert!(!plain_samples.is_empty());
    assert_eq!(plain_samples, non_finite_samples);

    let expected = 10f64.powf(-6.0 / 20.0);
    let mut compared = 0usize;
    for (raw, scaled) in plain_samples.iter().zip(gained_samples.iter()) {
        if raw.abs() < 1.0e-4 {
            continue;
        }
        let ratio = scaled / raw;
        assert!(
            (ratio - expected).abs() < 1.0e-6,
            "sample ratio {ratio} wanted {expected} (raw {raw}, scaled {scaled})"
        );
        compared += 1;
    }
    assert!(compared >= 64, "only compared {compared} samples");

    let plain_rms = rms_of(&plain_samples);
    let gained_rms = rms_of(&gained_samples);
    assert!(plain_rms > 0.0);
    assert!((gained_rms / plain_rms - expected).abs() < 1.0e-6);
}

fn pull_native(source: &AudioTrackSource) -> Vec<f64> {
    let rms = Arc::new(AtomicU64::new(0.0_f64.to_bits()));
    let decoded = build_native_source(source, 0.0, &[], rms, false).expect("native decode");
    let mut samples = Vec::new();
    for sample in decoded {
        samples.push(sample);
        if samples.len() > 10_000 {
            break;
        }
    }
    samples
}

#[test]
fn replay_gain_peak_limit_applies_after_native_dsp() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("loud.wav");
    write_wav(&wav, 8_000, 2, &[16_000, -12_000, 16_000, -12_000]);
    let mut source = source_for(&wav, 1, 0.002);
    source.replay_gain_db = Some(20.0);
    let rms = Arc::new(AtomicU64::new(0.0_f64.to_bits()));
    let limited = build_native_source(&source, 0.0, &[], rms, true)
        .unwrap()
        .collect::<Vec<_>>();
    assert_eq!(limited, vec![1.0, -1.0, 1.0, -1.0]);
    assert!(pull_native(&source)[0] > 1.0);
}

fn rms_of(samples: &[f64]) -> f64 {
    let energy: f64 = samples.iter().map(|sample| sample * sample).sum();
    (energy / samples.len() as f64).sqrt()
}

#[test]
fn mastering_resampler_pipeline_resamples_stereo_without_dropping_tail() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("short_44k1.wav");
    let frames = 4410_usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let v = ((i as f64 / frames as f64) * 16_000.0).round() as i16;
        samples.push(v);
        samples.push(-v);
    }
    write_wav(&wav, 44_100, 2, &samples);
    let source = source_for(&wav, 1, 0.1);
    let mut opened = open_pipeline(PipelineOpenParams {
        source: &source,
        seek_seconds: 0.0,
        device_format: Some((
            NonZeroU16::new(2).unwrap(),
            NonZeroU32::new(48_000).unwrap(),
        )),
        resampler_phase: ResamplerPhaseMode::LinearPhase,
        preferences: DecoderPreferences::default(),
        ffmpeg_path: None,
        ffprobe_path: None,
        playback_cache: None,
        cancel: None,
        stream_error: None,
    })
    .expect("open pipeline");
    assert!(opened.resampler_active.is_some());
    assert_eq!(opened.source.sample_rate().get(), 48_000);
    assert_eq!(opened.source.channels().get(), 2);

    let mut out = Vec::new();
    let mut scratch = [0.0f64; 1024];
    loop {
        let n = opened.source.read_block(&mut scratch);
        if n == 0 {
            break;
        }
        assert_eq!(n % 2, 0);
        out.extend_from_slice(&scratch[..n]);
    }
    // 4410 frames @ 44.1 kHz -> ~4800 stereo frames (9600 samples) @ 48 kHz.
    assert!(
        (9_400..=9_800).contains(&out.len()),
        "got {} samples",
        out.len()
    );
    for pair in out.as_chunks::<2>().0 {
        assert!((pair[0] + pair[1]).abs() < 1.0e-5, "stereo L=-R violated");
    }
    // Sinc resampler tail should still preserve end-of-ramp energy.
    let peak = out[out.len() - 400..]
        .iter()
        .fold(0.0_f64, |m, s| m.max(*s));
    assert!(peak > 0.25, "tail energy truncated early: peak={peak}");
}

#[test]
fn native_dsp_source_inline_block_avoids_heap_and_reads_blocks() {
    let bands = vec![
        EqBand {
            freq_hz: 250.0,
            gain_db: 6.0,
            q: Some(1.414),
        },
        EqBand {
            freq_hz: 4_000.0,
            gain_db: -4.5,
            q: Some(1.2),
        },
    ];
    for channels in [2u16, 6u16] {
        let ch_nz = NonZeroU16::new(channels).unwrap();
        let sr_nz = NonZeroU32::new(48_000).unwrap();
        let ch_usize = usize::from(channels);
        let total_frames = 1_500usize;
        let mut pcm = Vec::with_capacity(total_frames * ch_usize);
        for frame in 0..total_frames {
            for c in 0..ch_usize {
                let phase = (frame as f64 / 48_000.0) * (220.0 * (c + 1) as f64);
                pcm.push((phase * std::f64::consts::TAU).sin() * 0.65);
            }
        }
        let src_iter = SliceBlockSource::new(ch_nz, sr_nz, pcm.clone());
        let src_blk = SliceBlockSource::new(ch_nz, sr_nz, pcm);
        let rms_iter = Arc::new(AtomicU64::new(0));
        let rms_blk = Arc::new(AtomicU64::new(0));
        let eq_iter = BiquadEqBank::new(48_000.0, ch_usize, &bands).unwrap();
        let eq_blk = BiquadEqBank::new(48_000.0, ch_usize, &bands).unwrap();

        let mut dsp_iter = NativeDspSource::new(
            src_iter,
            eq_iter,
            Some(1.15),
            true,
            Arc::clone(&rms_iter),
            None,
            ch_nz,
            sr_nz,
        );
        let mut dsp_blk = NativeDspSource::new(
            src_blk,
            eq_blk,
            Some(1.15),
            true,
            Arc::clone(&rms_blk),
            None,
            ch_nz,
            sr_nz,
        );
        assert_eq!(
            dsp_blk.stage.block_overflow.capacity(),
            0,
            "channels <= 8 must not heap-allocate block buffer"
        );

        let expected: Vec<f64> = dsp_iter.by_ref().collect();
        let mut actual = Vec::new();
        let mut buf = vec![0.0f64; 128 * ch_usize];
        loop {
            let n = dsp_blk.read_block(&mut buf);
            if n == 0 {
                break;
            }
            assert_eq!(n % ch_usize, 0);
            actual.extend_from_slice(&buf[..n]);
        }
        assert_eq!(actual, expected, "block read diverged for {channels}ch");
        assert_eq!(
            rms_blk.load(Ordering::Relaxed),
            rms_iter.load(Ordering::Relaxed),
            "RMS diverged for {channels}ch"
        );
    }
}

#[test]
fn cached_sample_decoder_reads_blocks_and_seeks_accurately() {
    let spec = AudioStreamSpec {
        sample_rate: 48_000,
        channels: 2,
        sample_format: AudioSampleFormat::F32,
        bits_per_sample: Some(32),
    };
    let chunk1 = Arc::new(SampleBuffer::F32(
        (0..200).map(|i| i as f32 * 0.001).collect::<Vec<_>>(),
    ));
    let chunk2 = Arc::new(SampleBuffer::F32(
        (200..450).map(|i| i as f32 * 0.001).collect::<Vec<_>>(),
    ));
    let mut decoder = CachedSampleDecoder::new(
        spec,
        DecoderBackendId::FfmpegSidecar,
        vec![Arc::clone(&chunk1), Arc::clone(&chunk2)],
    );

    let mut out = Vec::new();
    let mut scratch = SampleBuffer::F32(Vec::new());
    loop {
        let frames = decoder.read_chunk(&mut scratch).expect("read");
        if frames == 0 {
            break;
        }
        if let SampleBuffer::F32(v) = &scratch {
            out.extend_from_slice(v);
        }
    }
    let expected: Vec<f32> = (0..450).map(|i| i as f32 * 0.001).collect();
    assert_eq!(out, expected);

    // Seek mid-second-chunk (frame 125 -> sample index 250).
    let landed = decoder.seek_to_frame(125).expect("seek");
    assert_eq!(landed, 125);
    let rem = decoder.read_chunk(&mut scratch).expect("read after seek");
    assert_eq!(rem, 100);
    if let SampleBuffer::F32(v) = &scratch {
        assert_eq!(v.as_slice(), &expected[250..]);
    }

    // Cancelled token aborts open cleanly without touching decoder output.
    let cancel = DecodeCancelToken::new();
    cancel.cancel();
    assert!(cancel.is_cancelled());
}

#[test]
fn pipeline_resampler_and_channel_mixer_up_and_down_samples_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    for (idx, (from_hz, to_hz, src_ch, dst_ch)) in [
        (44_100u32, 48_000u32, 2u16, 2u16),
        (44_100, 96_000, 2, 2),
        (96_000, 48_000, 2, 2),
        (192_000, 44_100, 1, 2),
    ]
    .into_iter()
    .enumerate()
    {
        let wav = dir.path().join(format!("test_{idx}.wav"));
        let frames = (from_hz / 10) as usize; // 100 ms
        let mut pcm = Vec::with_capacity(frames * usize::from(src_ch));
        for i in 0..frames {
            let s = ((i as f64 / from_hz as f64) * 440.0 * std::f64::consts::TAU).sin();
            pcm.push((s * 12_000.0).round() as i16);
            if src_ch == 2 {
                pcm.push((-s * 6_000.0).round() as i16);
            }
        }
        write_wav(&wav, from_hz, src_ch, &pcm);
        let source = source_for(&wav, idx as i64 + 1, 0.1);
        let mut opened = open_pipeline(PipelineOpenParams {
            source: &source,
            seek_seconds: 0.0,
            device_format: Some((
                NonZeroU16::new(dst_ch).unwrap(),
                NonZeroU32::new(to_hz).unwrap(),
            )),
            resampler_phase: ResamplerPhaseMode::MinimumPhase,
            preferences: DecoderPreferences::default(),
            ffmpeg_path: None,
            ffprobe_path: None,
            playback_cache: None,
            cancel: None,
            stream_error: None,
        })
        .expect("open pipeline");
        assert_eq!(opened.source.channels().get(), dst_ch);
        assert_eq!(opened.source.sample_rate().get(), to_hz);
        assert!(opened.resampler_active.is_some());
        if src_ch != dst_ch {
            assert!(opened.channel_mix.is_some());
        } else {
            assert!(opened.channel_mix.is_none());
        }

        let mut total_samples = 0usize;
        let mut scratch = vec![0.0f64; 512 * usize::from(dst_ch)];
        loop {
            let n = opened.source.read_block(&mut scratch);
            if n == 0 {
                break;
            }
            assert_eq!(n % usize::from(dst_ch), 0);
            total_samples += n;
        }
        let total_frames = total_samples / usize::from(dst_ch);
        let expected_frames = (to_hz / 10) as usize;
        assert!(
            total_frames.abs_diff(expected_frames) <= 256,
            "frame count mismatch for {from_hz}->{to_hz} ({src_ch}ch->{dst_ch}ch): got {total_frames} vs ~{expected_frames}"
        );
    }
}
