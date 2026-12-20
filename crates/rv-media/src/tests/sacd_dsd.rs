use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use rv_codec::{
    AudioSampleFormat, AudioStreamSpec, LogicalTrackSource, SampleBuffer, open_dsf,
    open_dsf_encoder, probe_wavpack_dsd_header,
};
#[cfg(unix)]
use rv_core::AacEncoderPreference;
use rv_core::{
    BatchEditRequest, BatchEditWarningKind, CoverEdit, EditSource, EncoderPreferences, FieldAction,
    FileFailureCode, FlacEncoderPreference, LibraryQuery, SacdAreaKind, SacdAreaPreference,
    TrackEditPlan, TranscodeMasteringOptions, TranscodePresetId, TranscodeTargetBitDepth,
    VirtualSubtrackLocator,
};
use rv_db::{LibraryRepository, TrackQueryOptions};
use rv_taglib::read_audio_metadata;

use super::common::{Scratch, jpeg_bytes, open_db, write_sine_wav};
use crate::batch_rules::preview_batch_edit;
#[cfg(unix)]
use crate::binaries::{probe_ffmpeg_capabilities, resolve_ffmpeg_binary};
use crate::metadata_edit::{ApplyEditsRequest, EditErrorCode, apply_track_edits};
use crate::probe::probe_audio_file;
use crate::scanner::{ScanOptions, import_library_paths, scan_library_root};
use crate::transcoder::{
    TranscodeErrorCode, TranscodeFileRequest, transcode_file, transcode_tracks,
};

const SECTOR: usize = 2048;
const FRAME_BYTES_PER_CHANNEL: usize = 4704;
const AREA_2CH_TOC_LSN: usize = 540;
const AREA_MC_TOC_LSN: usize = 550;
const AREA_TOC_SECTORS: usize = 6;
const AUDIO_2CH_LSN: usize = 560;
const AUDIO_MC_LSN: usize = 650;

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
            let h =
                1 + 2 * (cur.packets.len() + 1) + (cur.starts.len() + usize::from(starting)) * 3;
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
        put(img, pos, &[2, 0, 0, 0]);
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

fn build_dual_area_sacd_iso() -> Vec<u8> {
    // 2 stereo tracks x 6 frames = 12 frames (~160 ms), 1 multichannel track x 4 frames.
    let stereo_frames: Vec<(u32, Vec<u8>)> = (0..12)
        .map(|n| {
            let data: Vec<u8> = (0..2 * FRAME_BYTES_PER_CHANNEL)
                .map(|idx| {
                    if (idx / 2) % 2 == 0 {
                        0x69
                    } else {
                        ((idx * 17 + n as usize * 31 + 0x5A) & 0xFF) as u8
                    }
                })
                .collect();
            (n, data)
        })
        .collect();
    let mc_frames: Vec<(u32, Vec<u8>)> = (0..4)
        .map(|n| {
            let data: Vec<u8> = (0..6 * FRAME_BYTES_PER_CHANNEL)
                .map(|idx| ((idx * 13 + n as usize * 29 + 0xA5) & 0xFF) as u8)
                .collect();
            (n, data)
        })
        .collect();

    let stereo_sectors = pack_plain_sacd_frames(&stereo_frames);
    let mc_sectors = pack_plain_sacd_frames(&mc_frames);
    assert!(AUDIO_2CH_LSN + stereo_sectors.len() <= AUDIO_MC_LSN);
    let total_sectors = AUDIO_MC_LSN + mc_sectors.len() + 2;
    let mut img = vec![0_u8; total_sectors * SECTOR];

    let m = 510 * SECTOR;
    put(&mut img, m, b"SACDMTOC");
    img[m + 8] = 1;
    img[m + 9] = 20;
    put16(&mut img, m + 16, 1);
    put16(&mut img, m + 18, 1);
    put(&mut img, m + 24, b"CAT-RV-6");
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
            (0, 6, "Opening Echo", "Reelvox Ensemble"),
            (6, 6, "Second Movement", "Reelvox Ensemble"),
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
        &[(0, 4, "Surround Suite", "Reelvox Ensemble")],
        AUDIO_MC_LSN,
        &mc_sectors,
    );

    img
}

fn iff_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len() + (payload.len() & 1));
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn build_mark_payload(seconds: u8, samples: u32, mark_type: u16, title: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0_u16.to_be_bytes());
    out.push(0);
    out.push(seconds);
    out.extend_from_slice(&samples.to_be_bytes());
    out.extend_from_slice(&mark_type.to_be_bytes());
    out.extend_from_slice(&0_u16.to_be_bytes());
    out.extend_from_slice(&0_u16.to_be_bytes());
    out.extend_from_slice(&(title.len() as u32).to_be_bytes());
    out.extend_from_slice(title.as_bytes());
    out
}

fn build_two_chapter_dff() -> Vec<u8> {
    let sample_rate = 2_822_400_u32;
    let channels = 2_u16;
    let total_bytes = 2 * FRAME_BYTES_PER_CHANNEL * usize::from(channels);
    let dsd_bytes: Vec<u8> = (0..total_bytes)
        .map(|i| ((i * 19 + 0x33) & 0xFF) as u8)
        .collect();
    let split_sample = (FRAME_BYTES_PER_CHANNEL as u32) * 8;

    let mut prop_inner = Vec::new();
    prop_inner.extend_from_slice(b"SND ");
    prop_inner.extend_from_slice(&iff_chunk(b"FS  ", &sample_rate.to_be_bytes()));
    let mut chnl_payload = Vec::new();
    chnl_payload.extend_from_slice(&channels.to_be_bytes());
    chnl_payload.extend_from_slice(b"SLFT");
    chnl_payload.extend_from_slice(b"SRGT");
    prop_inner.extend_from_slice(&iff_chunk(b"CHNL", &chnl_payload));
    prop_inner.extend_from_slice(&iff_chunk(b"CMPR", b"DSD \0"));

    let mut diin = Vec::new();
    diin.extend_from_slice(&iff_chunk(
        b"MARK",
        &build_mark_payload(0, 0, 0, "DFF Part One"),
    ));
    diin.extend_from_slice(&iff_chunk(
        b"MARK",
        &build_mark_payload(0, split_sample, 0, "DFF Part Two"),
    ));

    let mut body = Vec::new();
    body.extend_from_slice(b"DSD ");
    body.extend_from_slice(&iff_chunk(b"FVER", &0x0105_0000_u32.to_be_bytes()));
    body.extend_from_slice(&iff_chunk(b"PROP", &prop_inner));
    body.extend_from_slice(&iff_chunk(b"DSD ", &dsd_bytes));
    body.extend_from_slice(&iff_chunk(b"DIIN", &diin));

    let mut frm8 = Vec::with_capacity(12 + body.len());
    frm8.extend_from_slice(b"FRM8");
    frm8.extend_from_slice(&(body.len() as u64).to_be_bytes());
    frm8.extend_from_slice(&body);
    frm8
}

#[tokio::test]
async fn sacd_iso_scan_respects_area_preference_skips_non_sacd_data_iso_attaches_folder_cover_and_reconciles_area_switch_incrementally()
 {
    let scratch = Scratch::new();
    let root = scratch.path("library");
    let sacd_dir = root.join("sacd_album");
    let dff_dir = root.join("dff_album");
    let dsf_dir = root.join("dsf_album");
    fs::create_dir_all(&sacd_dir).unwrap();
    fs::create_dir_all(&dff_dir).unwrap();
    fs::create_dir_all(&dsf_dir).unwrap();

    let iso_path = sacd_dir.join("disc.iso");
    fs::write(&iso_path, build_dual_area_sacd_iso()).unwrap();
    fs::write(sacd_dir.join("cover.jpg"), jpeg_bytes()).unwrap();

    // Non-SACD ISO-9660 bonus disc image in the same folder.
    let bonus_iso = sacd_dir.join("bonus.iso");
    let mut data_iso = vec![0_u8; 520 * SECTOR];
    data_iso[16 * SECTOR..16 * SECTOR + 6].copy_from_slice(b"\x01CD001");
    fs::write(&bonus_iso, data_iso).unwrap();

    // Multi-track DFF + sibling cover.jpg
    let dff_path = dff_dir.join("master.dff");
    fs::write(&dff_path, build_two_chapter_dff()).unwrap();
    fs::write(dff_dir.join("Folder.JPG"), jpeg_bytes()).unwrap();

    // Writable single-track DSF (and cover.jpg in parent must NOT be attached to DSF!).
    let dsf_path = dsf_dir.join("editable.dsf");
    let dsf_spec = AudioStreamSpec {
        sample_rate: 2_822_400,
        channels: 2,
        sample_format: AudioSampleFormat::Dsd1,
        bits_per_sample: Some(1),
    };
    let mut dsf_enc = open_dsf_encoder(&dsf_path, dsf_spec).unwrap();
    dsf_enc
        .write_block(&SampleBuffer::Dsd(vec![0x69_u8; 4096 * 2]))
        .unwrap();
    dsf_enc.finalize().unwrap();
    fs::write(dsf_dir.join("cover.jpg"), jpeg_bytes()).unwrap();

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let worklist_id = db.default_worklist_id();

    // 1. Scan root with PreferStereo:
    //    - 2 stereo SACD tracks + 2 DFF chapters + 1 DSF track = 5 tracks
    //    - bonus.iso silently skipped (`failed == 0`, zero rows inserted for bonus.iso)
    let r1 = scan_library_root(
        &db,
        &root,
        &ScanOptions {
            worklist_id: Some(worklist_id),
            sacd_area_preference: SacdAreaPreference::PreferStereo,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r1.failed, 0, "failures: {:?}", r1.failures);
    assert_eq!(r1.added, 5);

    let all_rows = repo
        .query_track_details(
            &LibraryQuery {
                limit: Some(100),
                ..LibraryQuery::default()
            },
            TrackQueryOptions::default(),
        )
        .unwrap();
    assert_eq!(all_rows.len(), 5);
    assert!(all_rows.iter().all(|t| !t.row.path.ends_with("bonus.iso")));

    let sacd_tracks: Vec<_> = all_rows
        .iter()
        .filter(|t| t.row.container == "sacd-iso")
        .collect();
    assert_eq!(sacd_tracks.len(), 2);
    for t in &sacd_tracks {
        assert!(!t.row.writable);
        assert!(t.row.has_cover);
        assert!(t.row.cover_hash.is_some());
        assert_eq!(t.row.sample_rate, Some(2_822_400));
        assert_eq!(t.row.bit_depth, Some(1));
        assert_eq!(t.row.channels, Some(2));
        assert_eq!(t.row.cue_path, None);
        assert_eq!(t.row.album.as_deref(), Some("Kind of SACD"));
        assert!(t.track_key.contains("#stereo:"));
    }

    let dff_tracks: Vec<_> = all_rows
        .iter()
        .filter(|t| t.row.container == "dsdiff")
        .collect();
    assert_eq!(dff_tracks.len(), 2);
    for t in &dff_tracks {
        assert!(!t.row.writable);
        assert!(t.row.has_cover);
        assert!(t.row.cover_hash.is_some());
        assert!(t.track_key.starts_with("dff:"));
    }

    let dsf_track = all_rows
        .iter()
        .find(|t| t.row.container == "dsf")
        .expect("dsf track");
    assert!(dsf_track.row.writable);
    assert!(
        !dsf_track.row.has_cover,
        "NoCover semantics for normal .dsf must NOT attach sibling cover.jpg"
    );

    // 2. Incremental rescan with ImportBoth adds multichannel [5.1] alongside stereo!
    let r2 = scan_library_root(
        &db,
        &root,
        &ScanOptions {
            full: false,
            worklist_id: Some(worklist_id),
            sacd_area_preference: SacdAreaPreference::ImportBoth,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r2.failed, 0);

    let all_rows = repo
        .query_track_details(
            &LibraryQuery {
                limit: Some(100),
                ..LibraryQuery::default()
            },
            TrackQueryOptions::default(),
        )
        .unwrap();
    let sacd_tracks: Vec<_> = all_rows
        .iter()
        .filter(|t| t.row.container == "sacd-iso")
        .collect();
    assert_eq!(sacd_tracks.len(), 3);
    let stereo = sacd_tracks
        .iter()
        .find(|t| t.track_key.contains("#stereo:1"))
        .unwrap();
    let multi = sacd_tracks
        .iter()
        .find(|t| t.track_key.contains("#multi:1"))
        .unwrap();
    assert_eq!(stereo.row.album.as_deref(), Some("Kind of SACD"));
    assert_eq!(multi.row.album.as_deref(), Some("Kind of SACD [5.1]"));
    assert_ne!(stereo.album_key, multi.album_key);
    assert_eq!(multi.row.channels, Some(6));

    // 3. Incremental rescan with PreferMultichannel prunes stereo SACD virtual rows!
    let r3 = scan_library_root(
        &db,
        &root,
        &ScanOptions {
            full: false,
            worklist_id: Some(worklist_id),
            sacd_area_preference: SacdAreaPreference::PreferMultichannel,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r3.failed, 0);

    let all_rows = repo
        .query_track_details(
            &LibraryQuery {
                limit: Some(100),
                ..LibraryQuery::default()
            },
            TrackQueryOptions::default(),
        )
        .unwrap();
    let sacd_tracks: Vec<_> = all_rows
        .iter()
        .filter(|t| t.row.container == "sacd-iso")
        .collect();
    assert_eq!(sacd_tracks.len(), 1);
    assert!(sacd_tracks[0].track_key.contains("#multi:1"));

    // 4. Direct import_library_paths on non-SACD bonus.iso returns FileFailureCode::Unsupported.
    let import_report = import_library_paths(&db, &[bonus_iso], &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(import_report.failed, 1);
    assert_eq!(import_report.added, 0);
    assert_eq!(import_report.failures[0].code, FileFailureCode::Unsupported);

    // 5. Tag & batch-edit read-only guard: SACD & DFF reject edits, while DSF allows ID3v2 writes!
    let sacd_id = sacd_tracks[0].row.id;
    let dff_id = dff_tracks[0].row.id;
    let dsf_id = dsf_track.row.id;

    for ro_id in [sacd_id, dff_id] {
        let preview = preview_batch_edit(
            &db,
            &BatchEditRequest {
                worklist_id,
                track_ids: vec![ro_id],
                fields: BTreeMap::from([(
                    "TITLE".to_owned(),
                    FieldAction::Set {
                        values: vec!["Blocked".to_owned()],
                    },
                )]),
                rules: Vec::new(),
                cover: Some(CoverEdit::Clear),
                summary: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(preview.warnings.len(), 1);
        assert_eq!(preview.warnings[0].kind, BatchEditWarningKind::Readonly);

        let err = apply_track_edits(
            &db,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::UiSingle,
                summary: "try edit".to_owned(),
                data_dir: scratch.path("data"),
                edits: vec![TrackEditPlan {
                    track_id: ro_id,
                    fields: BTreeMap::from([(
                        "TITLE".to_owned(),
                        FieldAction::Set {
                            values: vec!["Blocked".to_owned()],
                        },
                    )]),
                    cover: None,
                }],
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, EditErrorCode::Unsupported);
    }

    let dsf_edit = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "edit dsf".to_owned(),
            data_dir: scratch.path("data"),
            edits: vec![TrackEditPlan {
                track_id: dsf_id,
                fields: BTreeMap::from([(
                    "TITLE".to_owned(),
                    FieldAction::Set {
                        values: vec!["DSF Editable Title".to_owned()],
                    },
                )]),
                cover: None,
            }],
        },
    )
    .await
    .unwrap();
    assert_eq!(dsf_edit.updated_track_ids, vec![dsf_id]);
    assert_eq!(
        read_audio_metadata(&dsf_path).unwrap().properties["TITLE"],
        ["DSF Editable Title"]
    );
}

#[tokio::test]
async fn mastering_transcoder_converts_sacd_subtracks_to_wavpack_dsd_dsf_flac_88k2_and_aac_and_rejects_pcm_to_dsf()
 {
    let scratch = Scratch::new();
    let album_dir = scratch.path("sacd");
    fs::create_dir_all(&album_dir).unwrap();
    let iso_path = album_dir.join("disc.iso");
    fs::write(&iso_path, build_dual_area_sacd_iso()).unwrap();
    let cover_jpg = jpeg_bytes();
    fs::write(album_dir.join("cover.jpg"), &cover_jpg).unwrap();

    let out_dir = scratch.path("out");
    let subtrack = Some(VirtualSubtrackLocator::Sacd {
        area: SacdAreaKind::Stereo,
        track_no: 1,
    });

    // 1. SACD Track 1 -> WavPack (1-bit DSD fast-path)
    let wv_out = transcode_file(&TranscodeFileRequest {
        source_path: iso_path.clone(),
        dest_dir: Some(out_dir.clone()),
        preset_id: TranscodePresetId::WavPack,
        stem: Some("sacd_wv".to_owned()),
        subtrack,
        ..Default::default()
    })
    .await
    .unwrap();
    let wv_info = probe_wavpack_dsd_header(&wv_out.output_path)
        .unwrap()
        .expect("WavPack output from DSD must preserve WV_DSD_FLAG");
    assert_eq!(wv_info.sample_rate_hz, 2_822_400);
    assert_eq!(wv_info.channels, 2);
    let wv_meta = read_audio_metadata(&wv_out.output_path).unwrap();
    assert_eq!(wv_meta.properties["TITLE"], ["Opening Echo"]);
    assert_eq!(wv_meta.properties["ALBUM"], ["Kind of SACD"]);
    assert_eq!(wv_meta.pictures.len(), 1);
    assert_eq!(wv_meta.pictures[0].data, cover_jpg);

    // 2. SACD Track 1 -> DSF (1-bit DSD fast-path)
    let dsf_out = transcode_file(&TranscodeFileRequest {
        source_path: iso_path.clone(),
        dest_dir: Some(out_dir.clone()),
        preset_id: TranscodePresetId::Dsf,
        stem: Some("sacd_dsf".to_owned()),
        subtrack,
        ..Default::default()
    })
    .await
    .unwrap();
    let dsf_dec = open_dsf(&LogicalTrackSource::from_path(&dsf_out.output_path)).unwrap();
    assert_eq!(dsf_dec.spec().sample_rate, 2_822_400);
    assert_eq!(dsf_dec.spec().channels, 2);
    let dsf_meta = read_audio_metadata(&dsf_out.output_path).unwrap();
    assert_eq!(dsf_meta.properties["TITLE"], ["Opening Echo"]);
    assert_eq!(dsf_meta.pictures.len(), 1);
    assert_eq!(dsf_meta.pictures[0].data, cover_jpg);

    // 3. SACD Track 1 -> FLAC (24-bit / 88.2 kHz via PureRustFlacenc)
    let flac_out = transcode_file(&TranscodeFileRequest {
        source_path: iso_path.clone(),
        dest_dir: Some(out_dir.clone()),
        preset_id: TranscodePresetId::Flac,
        stem: Some("sacd_flac".to_owned()),
        subtrack,
        mastering: TranscodeMasteringOptions {
            target_sample_rate_hz: Some(88_200),
            target_bit_depth: Some(TranscodeTargetBitDepth::Int24),
            ..Default::default()
        },
        encoder_preferences: EncoderPreferences {
            flac_encoder: FlacEncoderPreference::PureRustFlacenc,
            ..Default::default()
        },
        ..Default::default()
    })
    .await
    .unwrap();
    let flac_probe = probe_audio_file(&flac_out.output_path, None).await.unwrap();
    assert_eq!(flac_probe.container, "flac");
    assert_eq!(flac_probe.sample_rate, Some(88_200));
    assert_eq!(flac_probe.bit_depth, Some(24));
    let flac_meta = read_audio_metadata(&flac_out.output_path).unwrap();
    assert_eq!(flac_meta.properties["TITLE"], ["Opening Echo"]);
    assert_eq!(flac_meta.pictures.len(), 1);
    assert_eq!(flac_meta.pictures[0].data, cover_jpg);

    // 4. SACD Track 1 -> AIFF & W64 (pure-Rust PCM encoders)
    let aiff_out = transcode_file(&TranscodeFileRequest {
        source_path: iso_path.clone(),
        dest_dir: Some(out_dir.clone()),
        preset_id: TranscodePresetId::Aiff,
        stem: Some("sacd_aiff".to_owned()),
        subtrack,
        ..Default::default()
    })
    .await
    .unwrap();
    let aiff_probe = probe_audio_file(&aiff_out.output_path, None).await.unwrap();
    assert_eq!(aiff_probe.container, "aiff");
    assert_eq!(aiff_probe.sample_rate, Some(88_200));
    let aiff_meta = read_audio_metadata(&aiff_out.output_path).unwrap();
    assert_eq!(aiff_meta.properties["TITLE"], ["Opening Echo"]);
    assert_eq!(aiff_meta.pictures.len(), 1);

    let w64_out = transcode_file(&TranscodeFileRequest {
        source_path: iso_path.clone(),
        dest_dir: Some(out_dir.clone()),
        preset_id: TranscodePresetId::W64,
        stem: Some("sacd_w64".to_owned()),
        subtrack,
        ..Default::default()
    })
    .await
    .unwrap();
    let w64_probe = probe_audio_file(&w64_out.output_path, None).await.unwrap();
    assert_eq!(w64_probe.container, "w64");
    assert_eq!(w64_probe.sample_rate, Some(88_200));

    // 5. SACD Track 1 -> AAC256 against an FFmpeg wrapper lacking aac_at / aac_mf:
    //    must dynamically detect capabilities via probe_ffmpeg_capabilities and fall back to `aac`.
    #[cfg(unix)]
    {
        let real_ffmpeg = resolve_ffmpeg_binary().unwrap();
        let old_ffmpeg = scratch.path("ffmpeg-no-native-aac.sh");
        let invoked_args = scratch.path("aac-args.log");
        fs::write(
            &old_ffmpeg,
            format!(
                r#"#!/bin/sh
if [ "$2" = "-encoders" ] || [ "$1" = "-encoders" ]; then
  printf 'Encoders:\n A....D aac                  AAC (Advanced Audio Coding)\n'
  exit 0
fi
if [ "$2" = "-muxers" ] || [ "$1" = "-muxers" ]; then
  printf 'File formats:\n  E mp4             MP4\n'
  exit 0
fi
printf '%s\n' "$*" > '{}'
exec '{}' "$@"
"#,
                invoked_args.display(),
                real_ffmpeg.display()
            ),
        )
        .unwrap();
        super::common::set_mode(&old_ffmpeg, 0o755);

        let caps = probe_ffmpeg_capabilities(Some(&old_ffmpeg)).unwrap();
        assert!(caps.encoders.contains("aac"));
        assert!(!caps.encoders.contains("aac_at"));
        assert!(!caps.encoders.contains("aac_mf"));
        assert!(caps.muxers.contains("mp4"));

        let aac_out = transcode_file(&TranscodeFileRequest {
            source_path: iso_path.clone(),
            dest_dir: Some(out_dir.clone()),
            preset_id: TranscodePresetId::Aac256,
            stem: Some("sacd_aac".to_owned()),
            ffmpeg_path: Some(old_ffmpeg),
            subtrack,
            encoder_preferences: EncoderPreferences {
                aac_encoder: AacEncoderPreference::Auto,
                ..Default::default()
            },
            ..Default::default()
        })
        .await
        .unwrap();
        let used = fs::read_to_string(&invoked_args).unwrap();
        assert!(
            used.contains("-c:a aac "),
            "expected fallback to aac, got: {used}"
        );
        let aac_probe = probe_audio_file(&aac_out.output_path, None).await.unwrap();
        assert_eq!(aac_probe.container, "mp4");
        assert_eq!(aac_probe.codec, "aac");
        let aac_meta = read_audio_metadata(&aac_out.output_path).unwrap();
        assert_eq!(aac_meta.properties["TITLE"], ["Opening Echo"]);
        assert_eq!(aac_meta.pictures.len(), 1);
        assert_eq!(aac_meta.pictures[0].data, cover_jpg);
    }

    // 6. Batch transcode_tracks on scanned SACD track embeds metadata + sibling cover.
    let db = open_db();
    scan_library_root(
        &db,
        &album_dir,
        &ScanOptions {
            worklist_id: Some(db.default_worklist_id()),
            sacd_area_preference: SacdAreaPreference::PreferStereo,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let repo = LibraryRepository::new(db.clone());
    let tracks = repo
        .query_track_details(
            &LibraryQuery {
                limit: Some(10),
                ..LibraryQuery::default()
            },
            TrackQueryOptions::default(),
        )
        .unwrap();
    assert_eq!(tracks.len(), 2);
    let batch_dir = scratch.path("batch-sacd-out");
    let batch = transcode_tracks(
        &db,
        &crate::TranscodeTracksRequest {
            worklist_id: db.default_worklist_id(),
            track_ids: vec![tracks[0].row.id],
            dest_dir: Some(batch_dir.clone()),
            preset_id: TranscodePresetId::Flac,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(batch.completed, 1);
    let batch_file = Path::new(batch.outcomes[0].output_path.as_deref().unwrap());
    let batch_meta = read_audio_metadata(batch_file).unwrap();
    assert_eq!(batch_meta.properties["TITLE"], ["Opening Echo"]);
    assert_eq!(batch_meta.pictures.len(), 1);
    assert_eq!(batch_meta.pictures[0].data, cover_jpg);

    // 7. PCM -> DSF MUST fail cleanly with TranscodeErrorCode::InvalidInput and zero .rv-tmp-* files.
    let wav_src = scratch.path("pcm_source.wav");
    write_sine_wav(&wav_src, 44_100, 100);
    let flac_src = scratch.path("pcm_source.flac");
    super::common::convert(&wav_src, &flac_src, &["-c:a", "flac"]);
    let dsf_reject_dir = scratch.path("pcm_to_dsf_out");
    fs::create_dir_all(&dsf_reject_dir).unwrap();
    let err = transcode_file(&TranscodeFileRequest {
        source_path: flac_src,
        dest_dir: Some(dsf_reject_dir.clone()),
        preset_id: TranscodePresetId::Dsf,
        ..Default::default()
    })
    .await
    .unwrap_err();
    assert_eq!(err.code, TranscodeErrorCode::InvalidInput);
    assert_eq!(
        fs::read_dir(&dsf_reject_dir).unwrap().count(),
        0,
        "PCM -> DSF rejection must leave zero temp or reserve files"
    );
}
