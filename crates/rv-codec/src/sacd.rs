//! Pure-Rust SACD `.iso` decoder and Scarlet Book TOC reader wrapping `scarletbook`.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use rv_core::{AudioSampleFormat, AudioStreamSpec, DecoderBackendId, SacdAreaKind};
use scarletbook::audio::FRAME_BYTES_PER_CHANNEL;
use scarletbook::toc::{Area, Track};
use scarletbook::{
    CursorOptions, Disc, Error as ScarletError, FrameContent, FrameSpan, IndexOptions,
    SectorFormat, Slot, TrackAudioCursor,
};

use crate::buffer::{AudioDecoder, LogicalTrackSource, SampleBuffer, resolve_cue_bounds};
use crate::error::CodecError;

const SACD_MASTER_TOC_MAGIC: &[u8; 8] = b"SACDMTOC";
const SACD_MASTER_TOC_LSN: u64 = 510;
const DSD64_SAMPLE_RATE: u32 = 2_822_400;
const DSD128_SAMPLE_RATE: u32 = 5_644_800;
const SACD_FRAME_RATE: u64 = 75;
const SACD_SAMPLES_PER_FRAME: u64 = (FRAME_BYTES_PER_CHANNEL as u64) * 8; // 37_632
const FRAMES_PER_CHUNK: usize = 4;

/// Metadata for a single track inside an SACD area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SacdTrackMetadata {
    pub track_no: u16,
    pub title: Option<String>,
    pub performer: Option<String>,
    pub composer: Option<String>,
    pub isrc: Option<String>,
    pub genre: Option<String>,
    pub start_frame: u32,
    pub duration_frames: u32,
    pub duration_ms: i64,
}

/// Metadata for an SACD disc area (`Stereo` or `Multichannel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SacdAreaMetadata {
    pub area: SacdAreaKind,
    pub channels: u16,
    pub sample_rate: u32,
    pub is_dst: bool,
    pub tracks: Vec<SacdTrackMetadata>,
}

/// Complete Scarlet Book TOC metadata for an SACD `.iso` image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SacdDiscMetadata {
    pub album_title: Option<String>,
    pub album_artist: Option<String>,
    pub disc_title: Option<String>,
    pub disc_artist: Option<String>,
    pub publisher: Option<String>,
    pub genre: Option<String>,
    pub year: Option<u16>,
    pub disc_number: Option<u16>,
    pub total_discs: Option<u16>,
    pub areas: Vec<SacdAreaMetadata>,
}

/// O(1) sector-510 signature probe checking `"SACDMTOC"` across 2048-, 2064-, and 2054-byte sectors
/// without loading the `.iso` into memory.
pub fn is_sacd_iso_file(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let file_len = meta.len();
    let mut sig = [0_u8; 8];
    for format in SectorFormat::DETECTION_ORDER {
        let offset = SACD_MASTER_TOC_LSN * format.stored_size() + format.data_offset();
        if offset.saturating_add(8) > file_len {
            continue;
        }
        if file.seek(SeekFrom::Start(offset)).is_err() {
            return false;
        }
        if file.read_exact(&mut sig).is_err() {
            return false;
        }
        if &sig == SACD_MASTER_TOC_MAGIC {
            return true;
        }
    }
    false
}

/// Reads the Scarlet Book Master TOC and Stereo / Multichannel Area TOCs from an SACD `.iso`.
pub fn read_sacd_disc_toc(path: &Path) -> Result<SacdDiscMetadata, CodecError> {
    let file = File::open(path)?;
    let mut disc = Disc::open(BufReader::new(file)).map_err(map_scarlet_err)?;
    let toc = disc.toc().clone();
    let master = &toc.master;

    let album_title = clean_opt_text(master.text.album_title.as_deref());
    let album_artist = clean_opt_text(master.text.album_artist.as_deref());
    let disc_title = clean_opt_text(master.text.disc_title.as_deref());
    let disc_artist = clean_opt_text(master.text.disc_artist.as_deref());
    let publisher = clean_opt_text(
        master
            .text
            .album_publisher
            .as_deref()
            .or(master.text.disc_publisher.as_deref()),
    );
    let genre = master
        .album_genres
        .iter()
        .chain(master.disc_genres.iter())
        .find_map(|g| g.name())
        .map(str::to_owned);
    let year = (master.date.year > 0).then_some(master.date.year);
    let disc_number = (master.album_sequence_number > 0).then_some(master.album_sequence_number);
    let total_discs = (master.album_set_size > 0).then_some(master.album_set_size);

    let mut areas = Vec::with_capacity(toc.areas.len());
    for area in &toc.areas {
        let area_kind = slot_to_area_kind(area.slot);
        let sample_rate = area_sample_rate(area);
        let is_dst = detect_area_is_dst(&mut disc, area);
        let tracks = area.tracks.iter().map(extract_track_metadata).collect();
        areas.push(SacdAreaMetadata {
            area: area_kind,
            channels: u16::from(area.channel_count),
            sample_rate,
            is_dst,
            tracks,
        });
    }

    Ok(SacdDiscMetadata {
        album_title,
        album_artist,
        disc_title,
        disc_artist,
        publisher,
        genre,
        year,
        disc_number,
        total_discs,
        areas,
    })
}

/// Opens a single track from an SACD `.iso` (`area`, 1-based `track_no`) for streaming DSD/DST decode.
pub fn open_sacd_subtrack(
    source: &LogicalTrackSource,
    area: SacdAreaKind,
    track_no: u16,
) -> Result<Box<dyn AudioDecoder>, CodecError> {
    if track_no == 0 {
        return Err(CodecError::unsupported("SACD track number must be >= 1"));
    }

    let file = File::open(&source.path)?;
    let mut disc = Disc::open(BufReader::new(file)).map_err(map_scarlet_err)?;
    let slot = area_kind_to_slot(area);
    let track_num = u32::from(track_no);

    disc.check_track(slot, track_num).map_err(map_scarlet_err)?;
    let _ = disc.enable_seek_index(slot, IndexOptions::new());

    let (channels, sample_rate, track_start_sacd, track_end_sacd, track_duration_sacd) = {
        let toc = disc.toc();
        let toc_area = toc
            .area(slot)
            .ok_or_else(|| CodecError::unsupported("Requested SACD area not present on disc"))?;
        let track = toc_area
            .track(track_num)
            .ok_or_else(|| CodecError::unsupported("Requested SACD track not found in area"))?;
        (
            u16::from(toc_area.channel_count),
            area_sample_rate(toc_area),
            track.start_frame,
            track.end_frame(),
            track.duration_frames,
        )
    };

    if channels == 0 {
        return Err(CodecError::corrupt("SACD area has zero channels"));
    }

    let raw_total_frames = u64::from(track_duration_sacd).saturating_mul(SACD_SAMPLES_PER_FRAME);
    let (cue_start_raw, cue_end_raw) =
        resolve_cue_bounds(source, sample_rate, Some(raw_total_frames));
    let cue_start_frame = cue_start_raw & !7;
    let cue_end_frame = cue_end_raw
        .unwrap_or(raw_total_frames)
        .min(raw_total_frames)
        .max(cue_start_frame)
        & !7;
    let logical_total_frames = cue_end_frame.saturating_sub(cue_start_frame);

    let mut dec = SacdSubtrackDecoder {
        disc,
        slot,
        track_start_sacd,
        track_end_sacd,
        spec: AudioStreamSpec {
            sample_rate,
            channels,
            sample_format: AudioSampleFormat::Dsd1,
            bits_per_sample: Some(1),
        },
        cue_start_frame,
        logical_total_frames,
        current_rel_frame: 0,
        cursor: None,
        skip_byte_frames: 0,
        eof: false,
    };
    dec.seek_to_frame(0)?;

    Ok(Box::new(dec))
}

#[derive(Debug)]
struct SacdSubtrackDecoder {
    disc: Disc<BufReader<File>>,
    slot: Slot,
    track_start_sacd: u32,
    track_end_sacd: u32,
    spec: AudioStreamSpec,
    cue_start_frame: u64,
    logical_total_frames: u64,
    current_rel_frame: u64,
    cursor: Option<TrackAudioCursor>,
    skip_byte_frames: usize,
    eof: bool,
}

impl AudioDecoder for SacdSubtrackDecoder {
    fn spec(&self) -> &AudioStreamSpec {
        &self.spec
    }

    fn backend_id(&self) -> DecoderBackendId {
        DecoderBackendId::ScarletBook
    }

    fn total_frames(&self) -> Option<u64> {
        Some(self.logical_total_frames)
    }

    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        out.reset_for(AudioSampleFormat::Dsd1);
        let SampleBuffer::Dsd(dst) = out else {
            unreachable!("reset_for(Dsd1) always yields SampleBuffer::Dsd");
        };
        if self.eof || self.current_rel_frame >= self.logical_total_frames {
            self.eof = true;
            return Ok(0);
        }

        let channels = usize::from(self.spec.channels.max(1));
        let remaining_1bit = self
            .logical_total_frames
            .saturating_sub(self.current_rel_frame);
        let mut remaining_byte_frames = usize::try_from(remaining_1bit / 8).unwrap_or(usize::MAX);
        if remaining_byte_frames == 0 {
            self.eof = true;
            return Ok(0);
        }

        let Some(mut cursor) = self.cursor.take() else {
            self.eof = true;
            return Ok(0);
        };

        let mut total_byte_frames_written = 0_usize;
        for _ in 0..FRAMES_PER_CHUNK {
            if remaining_byte_frames == 0 {
                break;
            }
            let next_res = {
                let mut audio = self.disc.read_track_audio(cursor);
                let item = audio.next();
                cursor = audio.into_cursor();
                item
            };
            let Some(frame_res) = next_res else {
                self.eof = true;
                break;
            };
            let frame = frame_res.map_err(map_scarlet_err)?;
            let frame_byte_frames = frame.data.len() / channels;
            let skip = self.skip_byte_frames.min(frame_byte_frames);
            self.skip_byte_frames = self.skip_byte_frames.saturating_sub(frame_byte_frames);
            let avail = frame_byte_frames.saturating_sub(skip);
            let take = avail.min(remaining_byte_frames);
            if take > 0 {
                let start_byte = skip * channels;
                let end_byte = start_byte + take * channels;
                dst.extend_from_slice(&frame.data[start_byte..end_byte]);
                total_byte_frames_written += take;
                remaining_byte_frames -= take;
                self.current_rel_frame += (take as u64) * 8;
            }
        }

        if !self.eof && self.current_rel_frame < self.logical_total_frames {
            self.cursor = Some(cursor);
        } else {
            self.eof = true;
        }

        Ok(total_byte_frames_written * 8)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError> {
        let snapped_rel = (target_frame.min(self.logical_total_frames)) & !7;
        self.current_rel_frame = snapped_rel;

        if snapped_rel >= self.logical_total_frames {
            self.cursor = None;
            self.skip_byte_frames = 0;
            self.eof = true;
            return Ok(snapped_rel);
        }

        let abs_1bit = self.cue_start_frame.saturating_add(snapped_rel);
        let sacd_offset = u32::try_from(abs_1bit / SACD_SAMPLES_PER_FRAME)
            .map_err(|_| CodecError::seek_failed("SACD frame offset overflow"))?;
        let intra_byte_frames = usize::try_from((abs_1bit % SACD_SAMPLES_PER_FRAME) / 8)
            .map_err(|_| CodecError::seek_failed("SACD intra-frame offset overflow"))?;
        let start_sacd = self.track_start_sacd.saturating_add(sacd_offset);
        if start_sacd >= self.track_end_sacd {
            self.cursor = None;
            self.skip_byte_frames = 0;
            self.eof = true;
            return Ok(snapped_rel);
        }

        let cursor = self
            .disc
            .audio_cursor(
                self.slot,
                FrameSpan::Range(start_sacd, self.track_end_sacd),
                CursorOptions::new(),
            )
            .map_err(map_scarlet_err)?;

        self.cursor = Some(cursor);
        self.skip_byte_frames = intra_byte_frames;
        self.eof = false;
        Ok(snapped_rel)
    }
}

fn slot_to_area_kind(slot: Slot) -> SacdAreaKind {
    match slot {
        Slot::TwoChannel => SacdAreaKind::Stereo,
        Slot::Multichannel => SacdAreaKind::Multichannel,
    }
}

fn area_kind_to_slot(kind: SacdAreaKind) -> Slot {
    match kind {
        SacdAreaKind::Stereo => Slot::TwoChannel,
        SacdAreaKind::Multichannel => Slot::Multichannel,
    }
}

fn area_sample_rate(area: &Area) -> u32 {
    match area.sample_frequency_code {
        5 => DSD128_SAMPLE_RATE,
        _ => DSD64_SAMPLE_RATE,
    }
}

fn detect_area_is_dst(disc: &mut Disc<BufReader<File>>, area: &Area) -> bool {
    if let Some(track) = area.tracks.first()
        && track.duration_frames > 0
        && let Ok(mut frames) =
            disc.range_frames(area.slot, track.start_frame, track.start_frame + 1)
        && let Some(Ok(frame)) = frames.next()
    {
        return matches!(frame.content, FrameContent::Dst(_));
    }
    area.frame_format == 0
}

fn extract_track_metadata(track: &Track) -> SacdTrackMetadata {
    let duration_ms =
        i64::try_from((u64::from(track.duration_frames) * 1000 + 37) / SACD_FRAME_RATE)
            .unwrap_or(i64::MAX);
    SacdTrackMetadata {
        track_no: u16::from(track.number),
        title: clean_opt_text(track.text.title.as_deref()),
        performer: clean_opt_text(track.text.performer.as_deref()),
        composer: clean_opt_text(track.text.composer.as_deref()),
        isrc: clean_opt_text(track.isrc.as_deref()),
        genre: track.genre.and_then(|g| g.name()).map(str::to_owned),
        start_frame: track.start_frame,
        duration_frames: track.duration_frames,
        duration_ms,
    }
}

fn clean_opt_text(raw: Option<&str>) -> Option<String> {
    let s = raw?;
    let cleaned: String = s.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn map_scarlet_err(err: ScarletError) -> CodecError {
    match err {
        ScarletError::Io(io_err) => CodecError::io(io_err.to_string()),
        ScarletError::Cancelled => CodecError::cancelled("SACD decode cancelled"),
        ScarletError::NotScarletbook
        | ScarletError::NoAudioAreas
        | ScarletError::ChannelCountUnsupported { .. } => CodecError::unsupported(err.to_string()),
        _ => CodecError::corrupt(err.to_string()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    const SECTOR: usize = 2048;
    const AREA_2CH_TOC_LSN: usize = 540;
    const AREA_MC_TOC_LSN: usize = 550;
    const AREA_TOC_SECTORS: usize = 6;
    const AUDIO_2CH_LSN: usize = 560;
    const AUDIO_MC_LSN: usize = 580;

    fn put(img: &mut [u8], at: usize, bytes: &[u8]) {
        img[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn put16(img: &mut [u8], at: usize, v: u16) {
        put(img, at, &v.to_be_bytes());
    }

    fn put32(img: &mut [u8], at: usize, v: u32) {
        put(img, at, &v.to_be_bytes());
    }

    fn tc(n: u32) -> [u8; 3] {
        [(n / 4500) as u8, (n / 75 % 60) as u8, (n % 75) as u8]
    }

    fn pack_plain_sacd_frames(frames: &[(u32, Vec<u8>)]) -> Vec<[u8; SECTOR]> {
        #[derive(Default)]
        struct PSector {
            starts: Vec<usize>,
            packets: Vec<(bool, usize, usize, usize)>,
            used: usize,
        }
        let mut plan: Vec<PSector> = vec![PSector::default()];
        for (i, (_, data)) in frames.iter().enumerate() {
            let mut off = 0;
            while off < data.len() {
                let starting = off == 0;
                let cur = plan.last_mut().unwrap();
                let need_new = cur.packets.len() == 7 || (starting && cur.starts.len() == 7);
                let h = 1
                    + 2 * (cur.packets.len() + 1)
                    + (cur.starts.len() + usize::from(starting)) * 3;
                if need_new || h + cur.used >= SECTOR {
                    plan.push(PSector::default());
                    continue;
                }
                let n = (data.len() - off).min(SECTOR - h - cur.used).min(2047);
                if starting {
                    cur.starts.push(i);
                }
                cur.packets.push((starting, i, off, n));
                cur.used += n;
                off += n;
            }
        }
        plan.into_iter()
            .filter(|s| !s.packets.is_empty())
            .map(|s| {
                let mut out = [0_u8; SECTOR];
                out[0] = ((s.starts.len() as u8) << 2) | ((s.packets.len() as u8) << 5);
                let mut at = 1;
                for &(start, _, _, len) in &s.packets {
                    let w = (u16::from(start) << 15) | (2 << 11) | len as u16;
                    put16(&mut out, at, w);
                    at += 2;
                }
                for &i in &s.starts {
                    put(&mut out, at, &tc(frames[i].0));
                    at += 3;
                }
                for &(_, i, off, len) in &s.packets {
                    put(&mut out, at, &frames[i].1[off..off + len]);
                    at += len;
                }
                out
            })
            .collect()
    }

    fn write_area_toc(
        img: &mut [u8],
        toc_lsn: usize,
        sig: &[u8; 8],
        channels: u8,
        area_cfg: u8,
        tracks: &[(u32, u32, &str, &str)],
        audio_start_lsn: usize,
        audio_sectors: &[[u8; SECTOR]],
    ) {
        let a = toc_lsn * SECTOR;
        put(img, a, sig);
        img[a + 8] = 1;
        img[a + 9] = 20;
        img[a + 20] = 4; // DSD64
        img[a + 21] = 2; // plain DSD
        img[a + 32] = channels;
        img[a + 33] = area_cfg;
        let playtime: u32 = tracks.iter().map(|t| t.1).sum();
        put(img, a + 64, &tc(playtime));
        img[a + 69] = tracks.len() as u8;
        put32(img, a + 72, audio_start_lsn as u32);
        put32(
            img,
            a + 76,
            (audio_start_lsn + audio_sectors.len() - 1) as u32,
        );
        img[a + 80] = 1;
        put(img, a + 88, b"en\x02");

        let ttxt = a + SECTOR;
        put(img, ttxt, b"SACDTTxt");
        let igl = a + 2 * SECTOR;
        put(img, igl, b"SACD_IGL");
        let trl1 = a + 4 * SECTOR;
        put(img, trl1, b"SACDTRL1");
        let trl2 = a + 5 * SECTOR;
        put(img, trl2, b"SACDTRL2");

        let mut text_at = 256;
        for (i, (start, dur, title, performer)) in tracks.iter().enumerate() {
            put32(img, trl1 + 8 + 4 * i, audio_start_lsn as u32);
            put32(img, trl1 + 1028 + 4 * i, 1);
            put(img, trl2 + 8 + 4 * i, &tc(*start));
            put(img, trl2 + 1028 + 4 * i, &tc(*dur));
            put(img, igl + 8 + 12 * i, b"XXAAA2600001");
            put(img, igl + 3072 + 4 * i, &[1, 0, 0, 11]); // Jazz

            put16(img, ttxt + 8 + 2 * i, text_at as u16);
            let mut pos = ttxt + text_at;
            put(img, pos, &[2, 0, 0, 0]); // 2 items
            pos += 4;
            img[pos] = 0x01; // Title
            img[pos + 1] = 0x20;
            pos += 2;
            put(img, pos, title.as_bytes());
            pos += title.len();
            img[pos] = 0;
            pos += 1;
            img[pos] = 0x02; // Performer
            img[pos + 1] = 0x20;
            pos += 2;
            put(img, pos, performer.as_bytes());
            pos += performer.len();
            img[pos] = 0;
            pos += 1;
            text_at = pos - ttxt;
        }

        for (i, sec) in audio_sectors.iter().enumerate() {
            put(img, (audio_start_lsn + i) * SECTOR, sec);
        }
    }

    pub(crate) fn build_dual_area_sacd_iso() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        // 4 SACD frames (2 tracks x 2 frames) for Stereo, 3 SACD frames for 5.1.
        let stereo_frames: Vec<(u32, Vec<u8>)> = (0..4)
            .map(|n| {
                let data: Vec<u8> = (0..2 * FRAME_BYTES_PER_CHANNEL)
                    .map(|idx| ((idx * 17 + n as usize * 31 + 0x5A) & 0xFF) as u8)
                    .collect();
                (n, data)
            })
            .collect();
        let mc_frames: Vec<(u32, Vec<u8>)> = (0..3)
            .map(|n| {
                let data: Vec<u8> = (0..6 * FRAME_BYTES_PER_CHANNEL)
                    .map(|idx| ((idx * 13 + n as usize * 29 + 0xA5) & 0xFF) as u8)
                    .collect();
                (n, data)
            })
            .collect();

        let stereo_sectors = pack_plain_sacd_frames(&stereo_frames);
        let mc_sectors = pack_plain_sacd_frames(&mc_frames);
        let total_sectors = AUDIO_MC_LSN + mc_sectors.len() + 2;
        let mut img = vec![0_u8; total_sectors * SECTOR];

        let m = 510 * SECTOR;
        put(&mut img, m, b"SACDMTOC");
        img[m + 8] = 1;
        img[m + 9] = 20;
        put16(&mut img, m + 16, 1);
        put16(&mut img, m + 18, 1);
        put(&mut img, m + 24, b"CAT-RV-1");
        put32(&mut img, m + 64, AREA_2CH_TOC_LSN as u32);
        put32(&mut img, m + 68, AREA_2CH_TOC_LSN as u32);
        put32(&mut img, m + 72, AREA_MC_TOC_LSN as u32);
        put32(&mut img, m + 76, AREA_MC_TOC_LSN as u32);
        put16(&mut img, m + 84, AREA_TOC_SECTORS as u16);
        put16(&mut img, m + 86, AREA_TOC_SECTORS as u16);
        put16(&mut img, m + 120, 2024);
        img[m + 122] = 6;
        img[m + 123] = 15;
        img[m + 128] = 1;
        put(&mut img, m + 136, b"en\x02");

        let t = m + SECTOR;
        put(&mut img, t, b"SACDText");
        put16(&mut img, t + 16, 64);
        put(&mut img, t + 64, b"Kind of SACD\0");
        put16(&mut img, t + 18, 80);
        put(&mut img, t + 80, b"Reelvox Ensemble\0");
        put(&mut img, m + 9 * SECTOR, b"SACD_Man");
        let master = img[m..m + 10 * SECTOR].to_vec();
        for copy in [520, 530] {
            put(&mut img, copy * SECTOR, &master);
        }

        write_area_toc(
            &mut img,
            AREA_2CH_TOC_LSN,
            b"TWOCHTOC",
            2,
            0,
            &[
                (0, 2, "Opening Echo", "Reelvox Ensemble"),
                (2, 2, "Second Movement", "Reelvox Ensemble"),
            ],
            AUDIO_2CH_LSN,
            &stereo_sectors,
        );
        write_area_toc(
            &mut img,
            AREA_MC_TOC_LSN,
            b"MULCHTOC",
            6,
            4,
            &[(0, 3, "Surround Suite", "Reelvox Ensemble")],
            AUDIO_MC_LSN,
            &mc_sectors,
        );

        let track2_expected =
            [stereo_frames[2].1.as_slice(), stereo_frames[3].1.as_slice()].concat();
        let mc_expected = [
            mc_frames[0].1.as_slice(),
            mc_frames[1].1.as_slice(),
            mc_frames[2].1.as_slice(),
        ]
        .concat();
        (img, track2_expected, mc_expected)
    }

    fn to_raw_2064_sectors(plain: &[u8]) -> Vec<u8> {
        let sectors = plain.len() / SECTOR;
        let mut out = vec![0_u8; sectors * 2064];
        for i in 0..sectors {
            out[i * 2064 + 12..i * 2064 + 12 + SECTOR]
                .copy_from_slice(&plain[i * SECTOR..(i + 1) * SECTOR]);
        }
        out
    }

    #[test]
    fn sacd_iso_probe_toc_and_subtrack_decode_and_seek_work_for_2048_and_2064_sectors() {
        let dir = TempDir::new().unwrap();
        let (plain_iso, track2_expected, mc_expected) = build_dual_area_sacd_iso();

        let plain_path = dir.path().join("disc_2048.iso");
        fs::write(&plain_path, &plain_iso).unwrap();
        let raw_path = dir.path().join("disc_2064.iso");
        fs::write(&raw_path, to_raw_2064_sectors(&plain_iso)).unwrap();

        // Non-SACD ISO-9660 image with CD001 at sector 16 and no SACDMTOC at 510.
        let non_sacd_path = dir.path().join("data.iso");
        let mut data_iso = vec![0_u8; 600 * SECTOR];
        data_iso[16 * SECTOR..16 * SECTOR + 6].copy_from_slice(b"\x01CD001");
        fs::write(&non_sacd_path, &data_iso).unwrap();

        assert!(is_sacd_iso_file(&plain_path));
        assert!(is_sacd_iso_file(&raw_path));
        assert!(!is_sacd_iso_file(&non_sacd_path));

        let toc = read_sacd_disc_toc(&plain_path).unwrap();
        assert_eq!(toc.album_title.as_deref(), Some("Kind of SACD"));
        assert_eq!(toc.album_artist.as_deref(), Some("Reelvox Ensemble"));
        assert_eq!(toc.year, Some(2024));
        assert_eq!(toc.areas.len(), 2);
        assert_eq!(toc.areas[0].area, SacdAreaKind::Stereo);
        assert_eq!(toc.areas[0].channels, 2);
        assert_eq!(toc.areas[0].sample_rate, 2_822_400);
        assert!(!toc.areas[0].is_dst);
        assert_eq!(toc.areas[0].tracks.len(), 2);
        assert_eq!(
            toc.areas[0].tracks[1].title.as_deref(),
            Some("Second Movement")
        );
        assert_eq!(toc.areas[1].area, SacdAreaKind::Multichannel);
        assert_eq!(toc.areas[1].channels, 6);

        // Decode stereo track 2 from 2064-byte raw sector ISO and verify bit-exact output + seek.
        let source = LogicalTrackSource::from_path(&raw_path);
        let mut dec = open_sacd_subtrack(&source, SacdAreaKind::Stereo, 2).unwrap();
        assert_eq!(dec.backend_id(), DecoderBackendId::ScarletBook);
        assert_eq!(dec.spec().sample_format, AudioSampleFormat::Dsd1);
        assert_eq!(dec.total_frames(), Some(2 * SACD_SAMPLES_PER_FRAME));

        let mut buf = SampleBuffer::with_format(AudioSampleFormat::Dsd1);
        let mut decoded = Vec::new();
        while dec.read_chunk(&mut buf).unwrap() > 0 {
            let SampleBuffer::Dsd(bytes) = &buf else {
                panic!("expected SampleBuffer::Dsd");
            };
            decoded.extend_from_slice(bytes);
        }
        assert_eq!(decoded, track2_expected);

        // Seek halfway (1 SACD frame + 100 byte-frames = 4804 byte-frames = 38432 1-bit frames).
        let seek_1bit = (4804_u64) * 8;
        assert_eq!(dec.seek_to_frame(seek_1bit + 3).unwrap(), seek_1bit);
        let mut tail = Vec::new();
        while dec.read_chunk(&mut buf).unwrap() > 0 {
            let SampleBuffer::Dsd(bytes) = &buf else {
                panic!("expected SampleBuffer::Dsd");
            };
            tail.extend_from_slice(bytes);
        }
        assert_eq!(tail, track2_expected[4804 * 2..]);

        // Decode 5.1 multichannel track 1.
        let mut mc_dec = open_sacd_subtrack(
            &LogicalTrackSource::from_path(&plain_path),
            SacdAreaKind::Multichannel,
            1,
        )
        .unwrap();
        assert_eq!(mc_dec.spec().channels, 6);
        let mut mc_out = Vec::new();
        while mc_dec.read_chunk(&mut buf).unwrap() > 0 {
            let SampleBuffer::Dsd(bytes) = &buf else {
                panic!("expected SampleBuffer::Dsd");
            };
            mc_out.extend_from_slice(bytes);
        }
        assert_eq!(mc_out, mc_expected);
    }

    #[test]
    fn sacd_rejects_truncated_corrupt_and_out_of_bounds_subtracks() {
        let dir = tempfile::tempdir().unwrap();
        let tiny = dir.path().join("tiny.iso");
        std::fs::write(&tiny, vec![0_u8; 64]).unwrap();
        assert!(!is_sacd_iso_file(&tiny));
        assert!(read_sacd_disc_toc(&tiny).is_err());

        // Non-SACD ISO of plausible size (>512*2048 bytes) with zeroed Master TOC.
        let non_sacd = dir.path().join("data.iso");
        std::fs::write(&non_sacd, vec![0_u8; 520 * 2048]).unwrap();
        assert!(!is_sacd_iso_file(&non_sacd));
        assert!(read_sacd_disc_toc(&non_sacd).is_err());
        assert!(
            open_sacd_subtrack(
                &LogicalTrackSource::from_path(&non_sacd),
                SacdAreaKind::Stereo,
                1
            )
            .is_err()
        );
    }
}
