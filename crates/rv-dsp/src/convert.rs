//! Exact lossless conversion from native decoder sample slices to 64-bit `f64`.

use rv_core::AudioSampleFormat;

/// Borrowed slice of interleaved PCM samples in a decoder's native format.
#[derive(Debug, Clone, Copy)]
pub enum SampleSlice<'a> {
    /// Signed 16-bit PCM (`[-32_768, 32_767]`).
    S16(&'a [i16]),
    /// Signed 24-bit PCM stored in sign-extended `i32` (`[-8_388_608, 8_388_607]`).
    S24(&'a [i32]),
    /// Signed 32-bit PCM (`[i32::MIN, i32::MAX]`).
    S32(&'a [i32]),
    /// 32-bit IEEE-754 float.
    F32(&'a [f32]),
    /// 64-bit IEEE-754 float.
    F64(&'a [f64]),
}

impl SampleSlice<'_> {
    /// Number of scalar samples (frames * channels) in this slice.
    #[inline]
    pub const fn len(&self) -> usize {
        match self {
            Self::S16(s) => s.len(),
            Self::S24(s) | Self::S32(s) => s.len(),
            Self::F32(s) => s.len(),
            Self::F64(s) => s.len(),
        }
    }

    /// Returns `true` when the slice contains zero samples.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Native sample format represented by this slice.
    #[inline]
    pub const fn format(&self) -> AudioSampleFormat {
        match self {
            Self::S16(_) => AudioSampleFormat::S16,
            Self::S24(_) => AudioSampleFormat::S24,
            Self::S32(_) => AudioSampleFormat::S32,
            Self::F32(_) => AudioSampleFormat::F32,
            Self::F64(_) => AudioSampleFormat::F64,
        }
    }
}

/// Converts native interleaved samples from `src` into normalized `[-1.0, 1.0]` `f64` samples in `dst`.
///
/// Returns the number of scalar samples written (`src.len().min(dst.len())`). Zero heap allocations.
pub fn samples_to_f64(src: SampleSlice<'_>, dst: &mut [f64]) -> usize {
    let count = src.len().min(dst.len());
    if count == 0 {
        return 0;
    }
    match src {
        SampleSlice::S16(samples) => {
            const SCALE: f64 = 1.0 / 32_768.0;
            for (d, &s) in dst[..count].iter_mut().zip(&samples[..count]) {
                *d = f64::from(s) * SCALE;
            }
        }
        SampleSlice::S24(samples) => {
            const SCALE: f64 = 1.0 / 8_388_608.0;
            for (d, &s) in dst[..count].iter_mut().zip(&samples[..count]) {
                *d = f64::from(s) * SCALE;
            }
        }
        SampleSlice::S32(samples) => {
            const SCALE: f64 = 1.0 / 2_147_483_648.0;
            for (d, &s) in dst[..count].iter_mut().zip(&samples[..count]) {
                *d = f64::from(s) * SCALE;
            }
        }
        SampleSlice::F32(samples) => {
            for (d, &s) in dst[..count].iter_mut().zip(&samples[..count]) {
                *d = if s.is_finite() { f64::from(s) } else { 0.0 };
            }
        }
        SampleSlice::F64(samples) => {
            for (d, &s) in dst[..count].iter_mut().zip(&samples[..count]) {
                *d = if s.is_finite() { s } else { 0.0 };
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_integer_and_float_formats_exactly() {
        let mut out = [99.0f64; 4];

        let n = samples_to_f64(SampleSlice::S16(&[i16::MIN, 0, 16_384, i16::MAX]), &mut out);
        assert_eq!(n, 4);
        assert_eq!(out[0], -1.0);
        assert_eq!(out[1], 0.0);
        assert_eq!(out[2], 0.5);
        assert!((out[3] - (32_767.0 / 32_768.0)).abs() < 1.0e-15);

        let n = samples_to_f64(
            SampleSlice::S24(&[-8_388_608, 0, 4_194_304, 8_388_607]),
            &mut out,
        );
        assert_eq!(n, 4);
        assert_eq!(out[0], -1.0);
        assert_eq!(out[1], 0.0);
        assert_eq!(out[2], 0.5);
        assert!((out[3] - (8_388_607.0 / 8_388_608.0)).abs() < 1.0e-15);

        let n = samples_to_f64(
            SampleSlice::S32(&[i32::MIN, 0, 1_073_741_824, i32::MAX]),
            &mut out,
        );
        assert_eq!(n, 4);
        assert_eq!(out[0], -1.0);
        assert_eq!(out[1], 0.0);
        assert_eq!(out[2], 0.5);
        assert!((out[3] - (2_147_483_647.0 / 2_147_483_648.0)).abs() < 1.0e-15);

        let n = samples_to_f64(
            SampleSlice::F32(&[-0.5, 0.25, f32::NAN, f32::INFINITY]),
            &mut out,
        );
        assert_eq!(n, 4);
        assert_eq!(out, [-0.5, 0.25, 0.0, 0.0]);

        let n = samples_to_f64(
            SampleSlice::F64(&[-0.75, 0.125, f64::NEG_INFINITY]),
            &mut out,
        );
        assert_eq!(n, 3);
        assert_eq!(out[..3], [-0.75, 0.125, 0.0]);
    }
}
