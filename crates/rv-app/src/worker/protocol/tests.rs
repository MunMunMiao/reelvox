#![forbid(unsafe_code)]

use std::io::Cursor;

use super::*;

fn framed<H: WireHeader>(header: &H, blob: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_frame(&mut bytes, header, blob).unwrap();
    bytes
}

#[test]
fn ready_requires_an_empty_blob() {
    let ready = WorkerOutput::<TaglibResponse>::Ready {
        protocol_version: PROTOCOL_VERSION,
        pid: 42,
    };
    assert!(write_frame(&mut Vec::new(), &ready, &[1]).is_err());
    let bytes = framed(&ready, &[]);
    assert!(matches!(
        read_frame::<WorkerOutput<TaglibResponse>>(&mut bytes.as_slice())
            .unwrap()
            .unwrap()
            .header,
        WorkerOutput::Ready {
            protocol_version: PROTOCOL_VERSION,
            pid: 42
        }
    ));
}

#[test]
fn multipart_taglib_request_and_response_round_trip() {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(OsString::from_vec(b"/bad-\xff.flac".to_vec()))
    };
    #[cfg(windows)]
    let path = {
        use std::os::windows::ffi::OsStringExt;
        PathBuf::from(OsString::from_wide(&[0xd800, u16::from(b'a')]))
    };
    let inputs = vec![
        TaglibPictureInput {
            data: vec![0, 7, 255],
            mime_type: Some("image/png".into()),
            description: Some("cover".into()),
            picture_type: Some("Front Cover".into()),
        },
        TaglibPictureInput::new(vec![3, 250]),
    ];
    let mut blob = Vec::new();
    let tags = BTreeMap::from([("TITLE".into(), vec!["Tagged".into()])]);
    let request = TaglibRequest::WriteMetadata {
        path: path.as_path().into(),
        properties: Some(tags.clone()),
        picture_metas: Some(PictureHeader::pack_inputs(&inputs, &mut blob).unwrap()),
        id3v2_version: Some(4),
    };
    let bytes = framed(&request, &blob);
    assert_eq!(blob, [0, 7, 255, 3, 250]);
    assert!(bytes.ends_with(&blob));
    assert!(
        !serde_json::to_string(&request)
            .unwrap()
            .contains("\"data\"")
    );
    let Frame { header, blob } = read_frame::<TaglibRequest>(&mut bytes.as_slice())
        .unwrap()
        .unwrap();
    let TaglibRequest::WriteMetadata {
        path: decoded,
        picture_metas,
        properties,
        id3v2_version,
    } = header
    else {
        panic!("unexpected request: {header:?}");
    };
    assert_eq!(PathBuf::from(decoded), path);
    assert_eq!(properties, Some(tags.clone()));
    assert_eq!(id3v2_version, Some(4));
    assert_eq!(
        PictureHeader::unpack_inputs(picture_metas.unwrap(), &blob).unwrap(),
        inputs
    );

    let metadata = TaglibMetadata {
        length_ms: 10,
        bitrate: 320,
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: 24,
        codec: "flac".into(),
        container: "flac".into(),
        properties: tags,
        pictures: inputs
            .into_iter()
            .map(|picture| TaglibPicture {
                data: picture.data,
                mime_type: picture.mime_type.unwrap_or_default(),
                description: picture.description.unwrap_or_default(),
                picture_type: picture.picture_type.unwrap_or_default(),
            })
            .collect(),
    };
    let (header, blob) = MetadataHeader::pack(metadata.clone()).unwrap();
    let bytes = framed(&TaglibResponse::Metadata(header), &blob);
    let Frame { header, blob } = read_frame::<TaglibResponse>(&mut bytes.as_slice())
        .unwrap()
        .unwrap();
    let TaglibResponse::Metadata(header) = header else {
        panic!("unexpected response: {header:?}");
    };
    assert_eq!(header.unpack(&blob).unwrap(), metadata);
}

fn spectrogram_parts() -> SpectrogramDataParts {
    SpectrogramDataParts {
        stats: SpectrogramStats {
            sample_rate: 48_000,
            channels: 2,
            total_frames: 2048,
            duration_secs: 2048.0 / 48_000.0,
            peak_dbfs: -2.0,
            rms_dbfs: -4.5,
            clipped_samples: 0,
            measured_cutoff_hz: Some(17_346.0),
        },
        fft_size: 512,
        window: WindowKind::Hann,
        columns: 2,
        freq_bins: 2,
        grids: vec![vec![i16::MIN, -1, 0, i16::MAX], vec![21, -563, 6000, -428]],
        mid_grid: Some(vec![0, -10, -20, -30]),
        side_grid: Some(vec![-6000, -1, 0, i16::MAX]),
    }
}

#[test]
fn spectrogram_grid_payload_is_little_endian_and_bit_exact() {
    let parts = spectrogram_parts();
    let (header, blob) =
        SpectrogramHeader::pack(SpectrogramData::from_parts(parts.clone()).unwrap()).unwrap();
    assert_eq!(&blob[..8], &[0, 0x80, 0xff, 0xff, 0, 0, 0xff, 0x7f]);
    let bytes = framed(&SpectrogramWorkerEvent::Completed(header), &blob);
    let Frame { header, blob } = read_frame::<SpectrogramWorkerEvent>(&mut bytes.as_slice())
        .unwrap()
        .unwrap();
    let SpectrogramWorkerEvent::Completed(header) = header else {
        panic!("unexpected event: {header:?}");
    };
    assert!(header.blob_len().is_ok());
    assert_eq!(header.unpack(&blob).unwrap().into_parts(), parts);
}

#[test]
fn rejects_bad_prefix_and_header_lengths_before_reading_a_body() {
    for len in [0, 3, MAX_FRAME_BYTES as u32 + 1, u32::MAX] {
        let prefix = len.to_le_bytes();
        assert_eq!(
            read_frame::<TaglibRequest>(&mut prefix.as_slice())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    let mut bytes = 5_u32.to_le_bytes().to_vec();
    bytes.extend(2_u32.to_le_bytes());
    assert_eq!(
        read_frame::<TaglibRequest>(&mut bytes.as_slice())
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    bytes[4..8].copy_from_slice(&1_u32.to_le_bytes());
    bytes.push(b'?');
    assert_eq!(
        read_frame::<TaglibRequest>(&mut bytes.as_slice())
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn rejects_all_truncations_and_preserves_clean_eof() {
    let request = TaglibRequest::WriteMetadata {
        path: Path::new("track.mp3").into(),
        properties: None,
        id3v2_version: None,
        picture_metas: Some(vec![PictureHeader {
            byte_len: 3,
            mime_type: None,
            description: None,
            picture_type: None,
        }]),
    };
    let bytes = framed(&request, &[1, 2, 3]);
    assert!(read_frame::<TaglibRequest>(&mut &[][..]).unwrap().is_none());
    for len in 1..bytes.len() {
        assert_eq!(
            read_frame::<TaglibRequest>(&mut &bytes[..len])
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof,
            "truncated at {len}"
        );
    }
}

#[test]
fn rejects_mismatched_or_overflowing_blob_claims_before_reading_the_blob() {
    let (header, blob) =
        SpectrogramHeader::pack(SpectrogramData::from_parts(spectrogram_parts()).unwrap()).unwrap();
    let mut bytes = framed(&SpectrogramWorkerEvent::Completed(header), &blob);
    let frame_len = bytes.len() as u32 - 4;
    bytes[..4].copy_from_slice(&(frame_len + 1).to_le_bytes());
    let mut cursor = Cursor::new(bytes);
    let error = read_frame::<SpectrogramWorkerEvent>(&mut cursor).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        cursor.position() as usize,
        cursor.get_ref().len() - blob.len()
    );

    let tags = TaglibRequest::WriteMetadata {
        path: Path::new("bad").into(),
        properties: None,
        id3v2_version: None,
        picture_metas: Some(vec![PictureHeader {
            byte_len: usize::MAX,
            mime_type: None,
            description: None,
            picture_type: None,
        }]),
    };
    assert!(write_frame(&mut Vec::new(), &tags, &[]).is_err());

    let (mut header, _) =
        SpectrogramHeader::pack(SpectrogramData::from_parts(spectrogram_parts()).unwrap()).unwrap();
    header.freq_bins = usize::MAX;
    assert!(header.blob_len().is_err());
}

#[test]
fn spectrogram_column_batch_round_trips_and_validates_bounds() {
    let batch = rv_audio::SpectrogramColumnBatch {
        sample_rate: 48_000,
        channels: 2,
        fft_size: 512,
        window: WindowKind::Hann,
        freq_bins: 2,
        merge_count: 1,
        appended_columns: 2,
        total_frames: 2_048,
        progress: 0.5,
        grids: vec![vec![i16::MIN, -1, 0, i16::MAX], vec![21, -563, 6000, -428]],
        mid_grid: Some(vec![0, -10, -20, -30]),
        side_grid: Some(vec![-6000, -1, 0, i16::MAX]),
    };
    let (header, blob) = SpectrogramBatchHeader::pack(batch.clone()).unwrap();
    assert_eq!(&blob[..8], &[0, 0x80, 0xff, 0xff, 0, 0, 0xff, 0x7f]);
    let bytes = framed(&SpectrogramWorkerEvent::Columns(header), &blob);
    let Frame { header, blob } = read_frame::<SpectrogramWorkerEvent>(&mut bytes.as_slice())
        .unwrap()
        .unwrap();
    let SpectrogramWorkerEvent::Columns(header) = header else {
        panic!("unexpected event: {header:?}");
    };
    assert!(header.blob_len().is_ok());
    assert_eq!(header.unpack(&blob).unwrap(), batch);

    let mut invalid = batch.clone();
    invalid.grids = vec![vec![0; 4]; 9];
    assert!(SpectrogramBatchHeader::pack(invalid).is_err());

    let mut empty = batch.clone();
    empty.appended_columns = 0;
    empty.grids = vec![vec![], vec![]];
    empty.mid_grid = Some(vec![]);
    empty.side_grid = Some(vec![]);
    assert!(SpectrogramBatchHeader::pack(empty).is_err());

    let mut bad_progress = batch;
    bad_progress.progress = f32::NAN;
    assert!(SpectrogramBatchHeader::pack(bad_progress).is_err());
}
