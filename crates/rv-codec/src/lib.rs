//! Pure-Rust and FFmpeg-sidecar lossless audio decoding for Reelvox (Tier 1).

#![forbid(unsafe_code)]

pub mod buffer;
pub mod cancel;
pub mod capabilities;
pub mod dff;
pub mod dsf;
pub mod dts_guard;
pub mod encoder;
pub mod error;
pub mod ffmpeg;
pub mod integrity;
pub mod mqa;
pub mod registry;
pub mod rf64_w64;
pub mod sacd;
pub mod symphonia_dec;
pub mod wavpack_dsd;

pub use buffer::{AudioDecoder, LogicalTrackSource, SampleBuffer};
pub use cancel::DecodeCancelToken;
pub use capabilities::{PlatformOs, available_transcode_formats, probe_media_codec_capabilities};
pub use dff::{DffChapterMetadata, open_dff, read_dff_chapters};
pub use dsf::{BIT_REVERSE_LUT, open_dsf};
pub use dts_guard::{WavBitstreamKind, sniff_wrapped_bitstream_in_wav};
pub use encoder::{
    AudioStreamEncoder, EncodedStreamSummary, open_aiff_encoder, open_dsf_encoder,
    open_flac_encoder, open_w64_encoder, open_wav_rf64_encoder,
    open_wav_rf64_encoder_with_threshold, open_wavpack_dsd_encoder,
};
pub use error::{CodecError, CodecErrorCode};
pub use ffmpeg::{DecoderTelemetry, FfmpegSidecarDecoder, decoder_telemetry};
pub use integrity::{RawAudioMd5Hasher, read_expected_container_md5};
pub use mqa::detect_mqa_from_tags_and_s24_frames;
pub use registry::{CodecOpenOptions, DecoderRegistry, OpenedDecoder};
pub use rf64_w64::{Rf64W64ProbeInfo, open_rf64_or_w64, probe_rf64_or_w64_header};
pub use rv_core::{
    AudioSampleFormat, AudioStreamSpec, DecoderBackendId, DecoderEnginePreference,
    DecoderPreferences, DsdDecoderPreference, MqaStreamInfo, MqaVariant, SacdAreaKind,
    SacdAreaPreference, VirtualSubtrackLocator,
};
pub use sacd::{
    SacdAreaMetadata, SacdDiscMetadata, SacdTrackMetadata, is_sacd_iso_file, open_sacd_subtrack,
    read_sacd_disc_toc,
};
pub use symphonia_dec::open_symphonia;
pub use wavpack_dsd::{WavPackDsdHeaderInfo, open_wavpack_dsd, probe_wavpack_dsd_header};
