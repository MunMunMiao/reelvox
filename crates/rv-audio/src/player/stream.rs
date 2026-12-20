//! In-memory decoder adapter for cached sidecar `SampleBuffer` chunks.

use std::sync::Arc;

use rv_codec::{AudioDecoder, CodecError, SampleBuffer};
use rv_core::{AudioStreamSpec, DecoderBackendId};

/// Replays cached raw `SampleBuffer` chunks from [`crate::cache::PlaybackCache`] as an
/// [`AudioDecoder`] with frame-accurate in-memory seeking and zero subprocess spawns.
pub(super) struct CachedSampleDecoder {
    spec: AudioStreamSpec,
    backend_id: DecoderBackendId,
    chunks: Vec<Arc<SampleBuffer>>,
    total_frames: u64,
    chunk_idx: usize,
    frame_in_chunk: usize,
    current_frame: u64,
}

impl CachedSampleDecoder {
    pub(super) fn new(
        spec: AudioStreamSpec,
        backend_id: DecoderBackendId,
        chunks: Vec<Arc<SampleBuffer>>,
    ) -> Self {
        let channels = spec.channels.max(1);
        let total_frames = chunks
            .iter()
            .map(|chunk| chunk.frames(channels) as u64)
            .sum();
        Self {
            spec,
            backend_id,
            chunks,
            total_frames,
            chunk_idx: 0,
            frame_in_chunk: 0,
            current_frame: 0,
        }
    }
}

impl AudioDecoder for CachedSampleDecoder {
    fn spec(&self) -> &AudioStreamSpec {
        &self.spec
    }

    fn backend_id(&self) -> DecoderBackendId {
        self.backend_id
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.total_frames)
    }

    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        out.clear();
        let channels = usize::from(self.spec.channels.max(1));
        while self.chunk_idx < self.chunks.len() {
            let chunk = &self.chunks[self.chunk_idx];
            let chunk_frames = chunk.frames(self.spec.channels);
            if self.frame_in_chunk >= chunk_frames {
                self.chunk_idx += 1;
                self.frame_in_chunk = 0;
                continue;
            }
            let start = self.frame_in_chunk * channels;
            let frames = chunk_frames - self.frame_in_chunk;
            let end = start + frames * channels;
            copy_sample_slice(chunk, start, end, out);
            self.chunk_idx += 1;
            self.frame_in_chunk = 0;
            self.current_frame = self.current_frame.saturating_add(frames as u64);
            return Ok(frames);
        }
        Ok(0)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError> {
        let clamped = target_frame.min(self.total_frames);
        let channels = self.spec.channels.max(1);
        let mut acc = 0u64;
        self.chunk_idx = self.chunks.len();
        self.frame_in_chunk = 0;
        for (idx, chunk) in self.chunks.iter().enumerate() {
            let frames = chunk.frames(channels) as u64;
            if clamped < acc.saturating_add(frames) {
                self.chunk_idx = idx;
                self.frame_in_chunk = (clamped - acc) as usize;
                break;
            }
            acc = acc.saturating_add(frames);
        }
        self.current_frame = clamped;
        Ok(clamped)
    }
}

fn copy_sample_slice(src: &SampleBuffer, start: usize, end: usize, dst: &mut SampleBuffer) {
    match src {
        SampleBuffer::S16(v) => {
            if let SampleBuffer::S16(out) = dst {
                out.clear();
                out.extend_from_slice(&v[start..end]);
            } else {
                *dst = SampleBuffer::S16(v[start..end].to_vec());
            }
        }
        SampleBuffer::S24(v) => {
            if let SampleBuffer::S24(out) = dst {
                out.clear();
                out.extend_from_slice(&v[start..end]);
            } else {
                *dst = SampleBuffer::S24(v[start..end].to_vec());
            }
        }
        SampleBuffer::S32(v) => {
            if let SampleBuffer::S32(out) = dst {
                out.clear();
                out.extend_from_slice(&v[start..end]);
            } else {
                *dst = SampleBuffer::S32(v[start..end].to_vec());
            }
        }
        SampleBuffer::F32(v) => {
            if let SampleBuffer::F32(out) = dst {
                out.clear();
                out.extend_from_slice(&v[start..end]);
            } else {
                *dst = SampleBuffer::F32(v[start..end].to_vec());
            }
        }
        SampleBuffer::F64(v) => {
            if let SampleBuffer::F64(out) = dst {
                out.clear();
                out.extend_from_slice(&v[start..end]);
            } else {
                *dst = SampleBuffer::F64(v[start..end].to_vec());
            }
        }
        SampleBuffer::Dsd(_) => {}
    }
}
