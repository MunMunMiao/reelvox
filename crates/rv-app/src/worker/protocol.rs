#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use rv_audio::{
    AudioDecodeErrorCode, SpectrogramColumnBatch, SpectrogramData, SpectrogramDataParts,
    SpectrogramRequest, SpectrogramStats, WindowKind,
};
use rv_core::VirtualSubtrackLocator;
use rv_taglib::{
    TaglibAudioSummary, TaglibErrorKind, TaglibMetadata, TaglibPicture, TaglibPictureInput,
    TaglibWriteResult,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub(super) const PROTOCOL_VERSION: u32 = 1;
pub(super) const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const HEADER_LENGTH_BYTES: usize = size_of::<u32>();

pub(super) fn invalid_frame(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

pub(super) trait WireHeader: Serialize + DeserializeOwned {
    fn blob_len(&self) -> io::Result<usize>;
}

#[derive(Debug)]
pub struct Frame<H> {
    pub header: H,
    pub(super) blob: Vec<u8>,
}

pub(super) fn write_frame(
    writer: &mut impl Write,
    header: &impl WireHeader,
    blob: &[u8],
) -> io::Result<()> {
    if header.blob_len()? != blob.len() {
        return Err(invalid_frame("Worker frame has a mismatched blob length"));
    }
    let header = serde_json::to_vec(header)?;
    let frame_len = HEADER_LENGTH_BYTES
        .saturating_add(header.len())
        .saturating_add(blob.len());
    if frame_len > MAX_FRAME_BYTES {
        return Err(invalid_frame("Worker frame exceeds 64 MiB"));
    }
    writer.write_all(&(frame_len as u32).to_le_bytes())?;
    writer.write_all(&(header.len() as u32).to_le_bytes())?;
    writer.write_all(&header)?;
    writer.write_all(blob)?;
    writer.flush()
}

pub(super) fn read_frame<H: WireHeader>(reader: &mut impl Read) -> io::Result<Option<Frame<H>>> {
    let mut len = [0; HEADER_LENGTH_BYTES];
    match reader.read_exact(&mut len[..1]) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    reader.read_exact(&mut len[1..])?;
    let frame_len = u32::from_le_bytes(len) as usize;
    if !(HEADER_LENGTH_BYTES..=MAX_FRAME_BYTES).contains(&frame_len) {
        return Err(invalid_frame("Invalid worker frame length"));
    }
    reader.read_exact(&mut len)?;
    let header_len = u32::from_le_bytes(len) as usize;
    let payload_len = frame_len - HEADER_LENGTH_BYTES;
    let blob_len = payload_len
        .checked_sub(header_len)
        .ok_or_else(|| invalid_frame("Worker header exceeds frame length"))?;
    let header: H = serde_json::from_slice(&read_payload(reader, header_len)?)?;
    if header.blob_len()? != blob_len {
        return Err(invalid_frame("Worker frame has a mismatched blob length"));
    }
    Ok(Some(Frame {
        header,
        blob: read_payload(reader, blob_len)?,
    }))
}

fn read_payload(reader: &mut impl Read, len: usize) -> io::Result<Vec<u8>> {
    // Grow with received bytes so a truncated length prefix alone cannot allocate 64 MiB.
    let mut bytes = Vec::new();
    if reader.take(len as u64).read_to_end(&mut bytes)? != len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Truncated worker frame",
        ));
    }
    Ok(bytes)
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum WorkerOutput<H> {
    Ready { protocol_version: u32, pid: u32 },
    Response(H),
}

impl<H: WireHeader> WireHeader for WorkerOutput<H> {
    fn blob_len(&self) -> io::Result<usize> {
        match self {
            Self::Ready { .. } => Ok(0),
            Self::Response(header) => header.blob_len(),
        }
    }
}

/// Native paths can be lossless even when they cannot be represented as JSON strings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WirePath {
    Utf8(String),
    #[cfg(unix)]
    Unix(Vec<u8>),
    #[cfg(windows)]
    Windows(Vec<u16>),
}

impl From<&Path> for WirePath {
    fn from(path: &Path) -> Self {
        if let Some(utf8) = path.to_str() {
            return Self::Utf8(utf8.to_owned());
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Self::Unix(path.as_os_str().as_bytes().to_vec())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            Self::Windows(path.as_os_str().encode_wide().collect())
        }
    }
}

impl From<WirePath> for PathBuf {
    fn from(path: WirePath) -> Self {
        match path {
            WirePath::Utf8(utf8) => Self::from(utf8),
            #[cfg(unix)]
            WirePath::Unix(bytes) => {
                use std::os::unix::ffi::OsStringExt;
                Self::from(OsString::from_vec(bytes))
            }
            #[cfg(windows)]
            WirePath::Windows(units) => {
                use std::os::windows::ffi::OsStringExt;
                Self::from(OsString::from_wide(&units))
            }
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PictureHeader<M> {
    pub(super) mime_type: M,
    pub(super) description: M,
    pub(super) picture_type: M,
    byte_len: usize,
}

impl PictureHeader<Option<String>> {
    pub(super) fn pack_inputs(
        pictures: &[TaglibPictureInput],
        blob: &mut Vec<u8>,
    ) -> io::Result<Vec<Self>> {
        picture_blob_len(pictures.iter().map(|picture| picture.data.len()))?;
        Ok(pictures
            .iter()
            .map(|picture| {
                blob.extend_from_slice(&picture.data);
                Self {
                    mime_type: picture.mime_type.clone(),
                    description: picture.description.clone(),
                    picture_type: picture.picture_type.clone(),
                    byte_len: picture.data.len(),
                }
            })
            .collect())
    }

    pub(super) fn unpack_inputs(
        headers: Vec<Self>,
        blob: &[u8],
    ) -> io::Result<Vec<TaglibPictureInput>> {
        unpack_pictures(headers, blob, |header, data| TaglibPictureInput {
            data,
            mime_type: header.mime_type,
            description: header.description,
            picture_type: header.picture_type,
        })
    }
}

fn picture_blob_len(lengths: impl IntoIterator<Item = usize>) -> io::Result<usize> {
    lengths.into_iter().try_fold(0usize, |total, len| {
        total
            .checked_add(len)
            .filter(|&sum| sum <= MAX_FRAME_BYTES - HEADER_LENGTH_BYTES)
            .ok_or_else(|| invalid_frame("Worker pictures exceed frame limit"))
    })
}

fn unpack_pictures<M, P>(
    headers: Vec<PictureHeader<M>>,
    blob: &[u8],
    build: impl Fn(PictureHeader<M>, Vec<u8>) -> P,
) -> io::Result<Vec<P>> {
    if picture_blob_len(headers.iter().map(|header| header.byte_len))? != blob.len() {
        return Err(invalid_frame(
            "Worker pictures have a mismatched blob length",
        ));
    }
    let mut remainder = blob;
    Ok(headers
        .into_iter()
        .map(|header| {
            let (bytes, rest) = remainder.split_at(header.byte_len);
            remainder = rest;
            build(header, bytes.to_vec())
        })
        .collect())
}

#[derive(Debug, Serialize, Deserialize)]
pub enum TaglibRequest {
    ReadSummaryWithCoverHash {
        path: WirePath,
    },
    ReadPrimaryCover {
        path: WirePath,
    },
    ReadTagsAndProperties {
        path: WirePath,
    },
    ReadMetadata {
        path: WirePath,
    },
    WriteMetadata {
        path: WirePath,
        properties: Option<BTreeMap<String, Vec<String>>>,
        picture_metas: Option<Vec<PictureHeader<Option<String>>>>,
        id3v2_version: Option<i32>,
    },
}

impl WireHeader for TaglibRequest {
    fn blob_len(&self) -> io::Result<usize> {
        if let Self::WriteMetadata {
            picture_metas: Some(pictures),
            ..
        } = self
        {
            return picture_blob_len(pictures.iter().map(|picture| picture.byte_len));
        }
        Ok(0)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum TaglibResponse {
    SummaryWithCoverHash {
        summary: TaglibAudioSummary,
        cover_hash: Option<String>,
    },
    PrimaryCover {
        summary: TaglibAudioSummary,
        mime: Option<String>,
        byte_len: usize,
    },
    TagsAndProperties {
        summary: TaglibAudioSummary,
    },
    Metadata(MetadataHeader),
    WriteResult(TaglibWriteResult),
    Error {
        kind: TaglibErrorKind,
        message: String,
    },
}

impl WireHeader for TaglibResponse {
    fn blob_len(&self) -> io::Result<usize> {
        match self {
            Self::PrimaryCover { mime, byte_len, .. } => {
                if mime.is_some() != (*byte_len != 0) {
                    return Err(invalid_frame("Invalid primary cover header"));
                }
                Ok(*byte_len)
            }
            Self::Metadata(header) => {
                picture_blob_len(header.picture_metas.iter().map(|picture| picture.byte_len))
            }
            _ => Ok(0),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MetadataHeader {
    length_ms: i64,
    bitrate: i32,
    sample_rate: i32,
    channels: i32,
    bits_per_sample: i32,
    codec: String,
    container: String,
    properties: BTreeMap<String, Vec<String>>,
    picture_metas: Vec<PictureHeader<String>>,
}

impl MetadataHeader {
    pub(super) fn pack(metadata: TaglibMetadata) -> io::Result<(Self, Vec<u8>)> {
        let len = picture_blob_len(metadata.pictures.iter().map(|picture| picture.data.len()))?;
        let mut blob = Vec::with_capacity(len);
        let picture_metas = metadata
            .pictures
            .into_iter()
            .map(|picture| {
                blob.extend_from_slice(&picture.data);
                PictureHeader {
                    mime_type: picture.mime_type,
                    description: picture.description,
                    picture_type: picture.picture_type,
                    byte_len: picture.data.len(),
                }
            })
            .collect();
        Ok((
            Self {
                length_ms: metadata.length_ms,
                bitrate: metadata.bitrate,
                sample_rate: metadata.sample_rate,
                channels: metadata.channels,
                bits_per_sample: metadata.bits_per_sample,
                codec: metadata.codec,
                container: metadata.container,
                properties: metadata.properties,
                picture_metas,
            },
            blob,
        ))
    }

    pub(super) fn unpack(self, blob: &[u8]) -> io::Result<TaglibMetadata> {
        Ok(TaglibMetadata {
            length_ms: self.length_ms,
            bitrate: self.bitrate,
            sample_rate: self.sample_rate,
            channels: self.channels,
            bits_per_sample: self.bits_per_sample,
            codec: self.codec,
            container: self.container,
            properties: self.properties,
            pictures: unpack_pictures(self.picture_metas, blob, |header, data| TaglibPicture {
                data,
                mime_type: header.mime_type,
                description: header.description,
                picture_type: header.picture_type,
            })?,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum SpectrogramWorkerRequest {
    Analyze(SpectrogramRequestWire),
}

impl WireHeader for SpectrogramWorkerRequest {
    fn blob_len(&self) -> io::Result<usize> {
        Ok(0)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SpectrogramRequestWire {
    file_path: WirePath,
    ffmpeg_path: Option<WirePath>,
    #[serde(default)]
    ffprobe_path: Option<WirePath>,
    source_sample_rate: Option<u32>,
    source_channels: Option<u16>,
    start_ms: Option<f64>,
    duration_ms: Option<f64>,
    expected_duration_ms: Option<f64>,
    fft_size: usize,
    window: WindowKind,
    max_columns: usize,
    #[serde(default)]
    subtrack: Option<VirtualSubtrackLocator>,
}

impl From<&SpectrogramRequest> for SpectrogramRequestWire {
    fn from(request: &SpectrogramRequest) -> Self {
        Self {
            file_path: request.file_path.as_path().into(),
            ffmpeg_path: request.ffmpeg_path.as_deref().map(WirePath::from),
            ffprobe_path: request.ffprobe_path.as_deref().map(WirePath::from),
            source_sample_rate: request.source_sample_rate,
            source_channels: request.source_channels,
            start_ms: request.start_ms,
            duration_ms: request.duration_ms,
            expected_duration_ms: request.expected_duration_ms,
            fft_size: request.fft_size,
            window: request.window,
            max_columns: request.max_columns,
            subtrack: request.subtrack,
        }
    }
}

impl From<SpectrogramRequestWire> for SpectrogramRequest {
    fn from(request: SpectrogramRequestWire) -> Self {
        Self {
            file_path: request.file_path.into(),
            ffmpeg_path: request.ffmpeg_path.map(PathBuf::from),
            ffprobe_path: request.ffprobe_path.map(PathBuf::from),
            source_sample_rate: request.source_sample_rate,
            source_channels: request.source_channels,
            start_ms: request.start_ms,
            duration_ms: request.duration_ms,
            expected_duration_ms: request.expected_duration_ms,
            fft_size: request.fft_size,
            window: request.window,
            max_columns: request.max_columns,
            subtrack: request.subtrack,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum SpectrogramWorkerEvent {
    Progress {
        fraction: f32,
    },
    Heartbeat,
    Columns(SpectrogramBatchHeader),
    Completed(SpectrogramHeader),
    Failed {
        code: AudioDecodeErrorCode,
        message: String,
    },
}

impl WireHeader for SpectrogramWorkerEvent {
    fn blob_len(&self) -> io::Result<usize> {
        match self {
            Self::Columns(header) => header.blob_len(),
            Self::Completed(header) => header.blob_len(),
            Self::Progress { fraction } if !(0.0..=1.0).contains(fraction) => {
                Err(invalid_frame("Invalid spectrogram progress"))
            }
            _ => Ok(0),
        }
    }
}

fn spectrogram_grid_bytes(columns: usize, freq_bins: usize) -> io::Result<usize> {
    columns
        .checked_mul(freq_bins)
        .and_then(|cells| cells.checked_mul(size_of::<i16>()))
        .filter(|&bytes| bytes != 0)
        .ok_or_else(|| invalid_frame("Invalid spectrogram grid dimensions"))
}

fn spectrogram_blob_len(
    columns: usize,
    freq_bins: usize,
    grid_count: usize,
    has_mid: bool,
    has_side: bool,
) -> io::Result<usize> {
    // The STFT emits at most eight channel grids, even for higher channel counts.
    if !(1..=8).contains(&grid_count) {
        return Err(invalid_frame("Invalid spectrogram grid count"));
    }
    let count = grid_count + usize::from(has_mid) + usize::from(has_side);
    spectrogram_grid_bytes(columns, freq_bins)?
        .checked_mul(count)
        .filter(|&len| len <= MAX_FRAME_BYTES - HEADER_LENGTH_BYTES)
        .ok_or_else(|| invalid_frame("Spectrogram grids exceed frame limit"))
}

fn pack_spectrogram_grids(
    capacity: usize,
    grids: Vec<Vec<i16>>,
    mid_grid: Option<Vec<i16>>,
    side_grid: Option<Vec<i16>>,
) -> Vec<u8> {
    let mut blob = Vec::with_capacity(capacity);
    for grid in grids.into_iter().chain(mid_grid).chain(side_grid) {
        for cell in grid {
            blob.extend_from_slice(&cell.to_le_bytes());
        }
    }
    blob
}

type UnpackedSpectrogramGrids = (Vec<Vec<i16>>, Option<Vec<i16>>, Option<Vec<i16>>);

fn unpack_spectrogram_grids(
    blob: &[u8],
    columns: usize,
    freq_bins: usize,
    expected_blob_len: usize,
    grid_count: usize,
    has_mid: bool,
    has_side: bool,
) -> io::Result<UnpackedSpectrogramGrids> {
    if expected_blob_len != blob.len() {
        return Err(invalid_frame("Spectrogram has a mismatched blob length"));
    }
    let grid_bytes = spectrogram_grid_bytes(columns, freq_bins)?;
    let mut grids = blob.chunks_exact(grid_bytes).map(|bytes| {
        bytes
            .as_chunks()
            .0
            .iter()
            .copied()
            .map(i16::from_le_bytes)
            .collect::<Vec<_>>()
    });
    Ok((
        grids.by_ref().take(grid_count).collect(),
        has_mid.then(|| grids.next()).flatten(),
        has_side.then(|| grids.next()).flatten(),
    ))
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SpectrogramBatchHeader {
    sample_rate: u32,
    channels: u16,
    fft_size: usize,
    window: WindowKind,
    freq_bins: usize,
    merge_count: u32,
    appended_columns: usize,
    grid_count: usize,
    has_mid: bool,
    has_side: bool,
    total_frames: u64,
    progress: f32,
}

impl SpectrogramBatchHeader {
    pub(super) fn progress(&self) -> f32 {
        self.progress
    }

    fn blob_len(&self) -> io::Result<usize> {
        if self.sample_rate == 0 || self.channels == 0 || self.fft_size == 0 {
            return Err(invalid_frame("Invalid spectrogram batch metadata"));
        }
        if !(0.0..=1.0).contains(&self.progress) {
            return Err(invalid_frame("Invalid spectrogram batch progress"));
        }
        spectrogram_blob_len(
            self.appended_columns,
            self.freq_bins,
            self.grid_count,
            self.has_mid,
            self.has_side,
        )
    }

    pub(super) fn pack(batch: SpectrogramColumnBatch) -> io::Result<(Self, Vec<u8>)> {
        let expected_cells = batch
            .appended_columns
            .checked_mul(batch.freq_bins)
            .filter(|&cells| cells != 0)
            .ok_or_else(|| invalid_frame("Invalid spectrogram batch dimensions"))?;
        if batch
            .grids
            .iter()
            .chain(&batch.mid_grid)
            .chain(&batch.side_grid)
            .any(|grid| grid.len() != expected_cells)
        {
            return Err(invalid_frame("Spectrogram batch grid length mismatch"));
        }
        let header = Self {
            sample_rate: batch.sample_rate,
            channels: batch.channels,
            fft_size: batch.fft_size,
            window: batch.window,
            freq_bins: batch.freq_bins,
            merge_count: batch.merge_count,
            appended_columns: batch.appended_columns,
            grid_count: batch.grids.len(),
            has_mid: batch.mid_grid.is_some(),
            has_side: batch.side_grid.is_some(),
            total_frames: batch.total_frames,
            progress: batch.progress,
        };
        let capacity = header.blob_len()?;
        let blob = pack_spectrogram_grids(capacity, batch.grids, batch.mid_grid, batch.side_grid);
        Ok((header, blob))
    }

    pub(super) fn unpack(self, blob: &[u8]) -> io::Result<SpectrogramColumnBatch> {
        let expected_len = self.blob_len()?;
        let (grids, mid_grid, side_grid) = unpack_spectrogram_grids(
            blob,
            self.appended_columns,
            self.freq_bins,
            expected_len,
            self.grid_count,
            self.has_mid,
            self.has_side,
        )?;
        Ok(SpectrogramColumnBatch {
            sample_rate: self.sample_rate,
            channels: self.channels,
            fft_size: self.fft_size,
            window: self.window,
            freq_bins: self.freq_bins,
            merge_count: self.merge_count,
            appended_columns: self.appended_columns,
            total_frames: self.total_frames,
            progress: self.progress,
            grids,
            mid_grid,
            side_grid,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SpectrogramHeader {
    stats: SpectrogramStats,
    fft_size: usize,
    window: WindowKind,
    columns: usize,
    freq_bins: usize,
    grid_count: usize,
    has_mid: bool,
    has_side: bool,
}

impl SpectrogramHeader {
    fn blob_len(&self) -> io::Result<usize> {
        spectrogram_blob_len(
            self.columns,
            self.freq_bins,
            self.grid_count,
            self.has_mid,
            self.has_side,
        )
    }

    pub(super) fn pack(data: SpectrogramData) -> io::Result<(Self, Vec<u8>)> {
        let parts = data.into_parts();
        let header = Self {
            stats: parts.stats,
            fft_size: parts.fft_size,
            window: parts.window,
            columns: parts.columns,
            freq_bins: parts.freq_bins,
            grid_count: parts.grids.len(),
            has_mid: parts.mid_grid.is_some(),
            has_side: parts.side_grid.is_some(),
        };
        let capacity = header.blob_len()?;
        let blob = pack_spectrogram_grids(capacity, parts.grids, parts.mid_grid, parts.side_grid);
        Ok((header, blob))
    }

    pub(super) fn unpack(self, blob: &[u8]) -> io::Result<SpectrogramData> {
        let expected_len = self.blob_len()?;
        let (grids, mid_grid, side_grid) = unpack_spectrogram_grids(
            blob,
            self.columns,
            self.freq_bins,
            expected_len,
            self.grid_count,
            self.has_mid,
            self.has_side,
        )?;
        SpectrogramData::from_parts(SpectrogramDataParts {
            stats: self.stats,
            fft_size: self.fft_size,
            window: self.window,
            columns: self.columns,
            freq_bins: self.freq_bins,
            grids,
            mid_grid,
            side_grid,
        })
        .map_err(|error| invalid_frame(error.to_string()))
    }
}

#[cfg(test)]
mod tests;
