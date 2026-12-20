pub mod aiff;
pub mod dsf_enc;
pub mod flac;
pub mod w64;
pub mod wav_rf64;
pub mod wavpack_dsd_enc;

use std::path::Path;

use rv_core::AudioStreamSpec;

use crate::buffer::SampleBuffer;
use crate::error::CodecError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodedStreamSummary {
    pub total_frames: u64,
    pub bytes_written: u64,
    pub upgraded_to_rf64: bool,
}

pub trait AudioStreamEncoder: Send {
    fn write_block(&mut self, block: &SampleBuffer) -> Result<(), CodecError>;
    fn finalize(self: Box<Self>) -> Result<EncodedStreamSummary, CodecError>;
}

pub fn open_flac_encoder(
    path: &Path,
    spec: AudioStreamSpec,
    compression_level: u8,
) -> Result<Box<dyn AudioStreamEncoder>, CodecError> {
    flac::FlacStreamEncoder::open(path, spec, compression_level)
        .map(|enc| Box::new(enc) as Box<dyn AudioStreamEncoder>)
}

pub fn open_wav_rf64_encoder(
    path: &Path,
    spec: AudioStreamSpec,
) -> Result<Box<dyn AudioStreamEncoder>, CodecError> {
    open_wav_rf64_encoder_with_threshold(path, spec, u64::from(u32::MAX))
}

pub fn open_wav_rf64_encoder_with_threshold(
    path: &Path,
    spec: AudioStreamSpec,
    rf64_threshold_bytes: u64,
) -> Result<Box<dyn AudioStreamEncoder>, CodecError> {
    wav_rf64::WavRf64StreamEncoder::open(path, spec, rf64_threshold_bytes)
        .map(|enc| Box::new(enc) as Box<dyn AudioStreamEncoder>)
}

pub fn open_aiff_encoder(
    path: &Path,
    spec: AudioStreamSpec,
) -> Result<Box<dyn AudioStreamEncoder>, CodecError> {
    aiff::AiffStreamEncoder::open(path, spec)
        .map(|enc| Box::new(enc) as Box<dyn AudioStreamEncoder>)
}

pub fn open_w64_encoder(
    path: &Path,
    spec: AudioStreamSpec,
) -> Result<Box<dyn AudioStreamEncoder>, CodecError> {
    w64::W64StreamEncoder::open(path, spec).map(|enc| Box::new(enc) as Box<dyn AudioStreamEncoder>)
}

pub fn open_dsf_encoder(
    path: &Path,
    spec: AudioStreamSpec,
) -> Result<Box<dyn AudioStreamEncoder>, CodecError> {
    dsf_enc::DsfStreamEncoder::open(path, spec)
        .map(|enc| Box::new(enc) as Box<dyn AudioStreamEncoder>)
}

pub fn open_wavpack_dsd_encoder(
    path: &Path,
    spec: AudioStreamSpec,
) -> Result<Box<dyn AudioStreamEncoder>, CodecError> {
    wavpack_dsd_enc::WavPackDsdStreamEncoder::open(path, spec)
        .map(|enc| Box::new(enc) as Box<dyn AudioStreamEncoder>)
}
