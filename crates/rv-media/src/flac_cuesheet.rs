//! Pure-Rust parser for FLAC RFC 9639 binary `METADATABLOCK_CUESHEET` (Block Type 5).

use std::fmt::Write as _;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::cue::{CueError, CueErrorCode};
use crate::support::open_regular_file;

const MAX_FLAC_CUESHEET_BYTES: usize = 4 * 1024 * 1024;
const FLAC_CUESHEET_HEADER_BYTES: usize = 396;
const FLAC_CUESHEET_TRACK_BYTES: usize = 36;
const FLAC_CUESHEET_INDEX_BYTES: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlacBinaryCueTrack {
    pub track_number: u8,
    pub is_audio: bool,
    pub pre_emphasis: bool,
    pub isrc: Option<String>,
    pub track_offset_samples: u64,
    pub index01_sample: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlacBinaryCueSheet {
    pub catalog: Option<String>,
    pub lead_in_samples: u64,
    pub is_compact_disc: bool,
    pub lead_out_samples: Option<u64>,
    pub tracks: Vec<FlacBinaryCueTrack>,
}

/// Reads an RFC 9639 `METADATABLOCK_CUESHEET` (Block Type 5) from a FLAC file, if present.
pub fn read_flac_binary_cuesheet(path: &Path) -> Result<Option<FlacBinaryCueSheet>, CueError> {
    let mut file = open_regular_file(path).map_err(|error| {
        CueError::new(
            CueErrorCode::Io,
            format!("Cannot open FLAC file ({}): {error}", path.display()),
        )
    })?;

    let mut magic = [0_u8; 4];
    if file.read_exact(&mut magic).is_err() {
        return Ok(None);
    }

    if &magic[..3] == b"ID3" {
        let mut id3_rest = [0_u8; 6];
        if file.read_exact(&mut id3_rest).is_err() {
            return Ok(None);
        }
        let flags = id3_rest[1];
        let sync = &id3_rest[2..6];
        if sync.iter().any(|&b| b >= 0x80) {
            return Ok(None);
        }
        let tag_size = (u64::from(sync[0]) << 21)
            | (u64::from(sync[1]) << 14)
            | (u64::from(sync[2]) << 7)
            | u64::from(sync[3]);
        let footer = if (flags & 0x10) != 0 { 10 } else { 0 };
        if file
            .seek(SeekFrom::Current(
                i64::try_from(tag_size + footer).unwrap_or(i64::MAX),
            ))
            .is_err()
        {
            return Ok(None);
        }
        if file.read_exact(&mut magic).is_err() {
            return Ok(None);
        }
    }

    if &magic != b"fLaC" {
        return Ok(None);
    }

    loop {
        let mut block_header = [0_u8; 4];
        match file.read_exact(&mut block_header) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(error) => {
                return Err(CueError::new(
                    CueErrorCode::Io,
                    format!("Failed reading FLAC metadata header: {error}"),
                ));
            }
        }
        let last_block = (block_header[0] & 0x80) != 0;
        let block_type = block_header[0] & 0x7f;
        let block_len = (usize::from(block_header[1]) << 16)
            | (usize::from(block_header[2]) << 8)
            | usize::from(block_header[3]);

        if block_type == 127 {
            return Err(CueError::new(
                CueErrorCode::Parse,
                "Invalid FLAC metadata block type 127",
            ));
        }

        if block_type == 5 {
            if block_len > MAX_FLAC_CUESHEET_BYTES {
                return Err(CueError::new(
                    CueErrorCode::Parse,
                    format!("FLAC CUESHEET block too large ({block_len} bytes)"),
                ));
            }
            let mut payload = vec![0_u8; block_len];
            file.read_exact(&mut payload).map_err(|error| {
                CueError::new(
                    CueErrorCode::Parse,
                    format!("Truncated FLAC CUESHEET block: {error}"),
                )
            })?;
            return parse_flac_cuesheet_block(&payload).map(Some);
        }

        if last_block {
            return Ok(None);
        }

        file.seek(SeekFrom::Current(
            i64::try_from(block_len).unwrap_or(i64::MAX),
        ))
        .map_err(|error| {
            CueError::new(
                CueErrorCode::Io,
                format!("Failed skipping FLAC metadata block: {error}"),
            )
        })?;
    }
}

/// Parses raw RFC 9639 `METADATABLOCK_CUESHEET` payload bytes.
pub fn parse_flac_cuesheet_block(data: &[u8]) -> Result<FlacBinaryCueSheet, CueError> {
    if data.len() < FLAC_CUESHEET_HEADER_BYTES {
        return Err(CueError::new(
            CueErrorCode::Parse,
            format!(
                "FLAC CUESHEET block shorter than {FLAC_CUESHEET_HEADER_BYTES} bytes ({})",
                data.len()
            ),
        ));
    }

    let catalog = trim_ascii_nul(&data[0..128]);
    let lead_in_samples = u64::from_be_bytes([
        data[128], data[129], data[130], data[131], data[132], data[133], data[134], data[135],
    ]);
    let is_compact_disc = (data[136] & 0x80) != 0;
    let num_tracks = usize::from(data[395]);

    let mut pos = FLAC_CUESHEET_HEADER_BYTES;
    let mut lead_out_samples = None;
    let mut tracks = Vec::with_capacity(num_tracks);

    for _ in 0..num_tracks {
        let Some(track_end) = pos.checked_add(FLAC_CUESHEET_TRACK_BYTES) else {
            return Err(CueError::new(
                CueErrorCode::Parse,
                "FLAC CUESHEET track offset overflow",
            ));
        };
        if track_end > data.len() {
            return Err(CueError::new(
                CueErrorCode::Parse,
                "Truncated track entry in FLAC CUESHEET block",
            ));
        }
        let track_offset_samples = u64::from_be_bytes([
            data[pos],
            data[pos + 1],
            data[pos + 2],
            data[pos + 3],
            data[pos + 4],
            data[pos + 5],
            data[pos + 6],
            data[pos + 7],
        ]);
        let track_number = data[pos + 8];
        let isrc = trim_ascii_nul(&data[pos + 9..pos + 21]);
        let track_flags = data[pos + 21];
        let is_audio = (track_flags & 0x80) == 0;
        let pre_emphasis = (track_flags & 0x40) != 0;
        let num_indices = usize::from(data[pos + 35]);
        pos = track_end;

        let Some(indices_bytes) = num_indices.checked_mul(FLAC_CUESHEET_INDEX_BYTES) else {
            return Err(CueError::new(
                CueErrorCode::Parse,
                "FLAC CUESHEET index count overflow",
            ));
        };
        let Some(indices_end) = pos.checked_add(indices_bytes) else {
            return Err(CueError::new(
                CueErrorCode::Parse,
                "FLAC CUESHEET index offset overflow",
            ));
        };
        if indices_end > data.len() {
            return Err(CueError::new(
                CueErrorCode::Parse,
                "Truncated index points in FLAC CUESHEET block",
            ));
        }

        let mut index01_sample = None;
        for idx in 0..num_indices {
            let idx_pos = pos + idx * FLAC_CUESHEET_INDEX_BYTES;
            let rel_offset = u64::from_be_bytes([
                data[idx_pos],
                data[idx_pos + 1],
                data[idx_pos + 2],
                data[idx_pos + 3],
                data[idx_pos + 4],
                data[idx_pos + 5],
                data[idx_pos + 6],
                data[idx_pos + 7],
            ]);
            let index_number = data[idx_pos + 8];
            if index_number == 1 && index01_sample.is_none() {
                index01_sample = Some(track_offset_samples.saturating_add(rel_offset));
            }
        }
        pos = indices_end;

        if track_number == 170 || track_number == 255 {
            lead_out_samples = Some(track_offset_samples);
        } else if (1..=99).contains(&track_number) && is_audio {
            tracks.push(FlacBinaryCueTrack {
                track_number,
                is_audio,
                pre_emphasis,
                isrc,
                track_offset_samples,
                index01_sample: index01_sample.unwrap_or(track_offset_samples),
            });
        }
    }

    if tracks.is_empty() {
        return Err(CueError::new(
            CueErrorCode::Parse,
            "FLAC CUESHEET block contains no audio tracks",
        ));
    }

    Ok(FlacBinaryCueSheet {
        catalog,
        lead_in_samples,
        is_compact_disc,
        lead_out_samples,
        tracks,
    })
}

/// Synthesizes canonical CUE text from a parsed FLAC Block Type 5 `CUESHEET`.
pub fn synthesize_cue_text_from_flac_block5(
    file_name: &str,
    sample_rate: u32,
    block: &FlacBinaryCueSheet,
) -> String {
    let sr = u128::from(if sample_rate == 0 {
        44_100
    } else {
        sample_rate
    });
    let mut out = String::new();
    if let Some(catalog) = &block.catalog {
        let clean = sanitize_cue_token(catalog);
        if !clean.is_empty() {
            let _ = writeln!(out, "CATALOG {clean}");
        }
    }
    let clean_file = sanitize_cue_token(file_name);
    let file_token = if clean_file.is_empty() {
        "audio.flac"
    } else {
        clean_file.as_str()
    };
    let _ = writeln!(out, "FILE \"{file_token}\" WAVE");

    for track in &block.tracks {
        if !track.is_audio || !(1..=99).contains(&track.track_number) {
            continue;
        }
        let _ = writeln!(out, "  TRACK {:02} AUDIO", track.track_number);
        let _ = writeln!(out, "    TITLE \"Track {:02}\"", track.track_number);
        if let Some(isrc) = &track.isrc {
            let clean = sanitize_cue_token(isrc);
            if !clean.is_empty() {
                let _ = writeln!(out, "    ISRC {clean}");
            }
        }
        let total_frames = ((u128::from(track.index01_sample) * 75 + (sr / 2)) / sr)
            .min(u128::from(u64::MAX)) as u64;
        let ff = total_frames % 75;
        let total_secs = total_frames / 75;
        let ss = total_secs % 60;
        let mm = total_secs / 60;
        let _ = writeln!(out, "    INDEX 01 {mm:02}:{ss:02}:{ff:02}");
    }
    out
}

fn trim_ascii_nul(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let text = std::str::from_utf8(&bytes[..end]).ok()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn sanitize_cue_token(value: &str) -> String {
    value
        .chars()
        .filter(|&c| !matches!(c, '\r' | '\n' | '\0' | '"'))
        .collect::<String>()
        .trim()
        .to_owned()
}
