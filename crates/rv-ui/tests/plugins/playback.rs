//! Native PCM fixtures and waits for work on the real headless player thread.

use std::path::Path;

use gpui_kit::{Context, TestAppContext};
use rv_audio::{AudioTap, AudioTapSnapshot, PlayerStatus, TapPoint, TapStreamState};
use rv_ui::WorkbenchState;
use rv_ui::test_support::{Boot, plugin_host, sample_track, seed_one_track, until};

pub(super) const SECONDS: u32 = 24;
const SAMPLE_RATE: u32 = 48_000;

pub(super) fn seed_wav(
    boot: &Boot,
    cx: &mut TestAppContext,
    dir: &Path,
    index: i64,
    title: &str,
    sound: bool,
) -> i64 {
    let path = dir.join(format!("{title}.wav"));
    let frames = SECONDS * SAMPLE_RATE;
    let data_len = frames * 4;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&[1, 0, 2, 0]);
    bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE * 4).to_le_bytes());
    bytes.extend_from_slice(&[4, 0, 16, 0]);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    if sound {
        // Full-scale correlated stereo at first, then silence for same-voice seek assertions.
        for frame in 0..8 * SAMPLE_RATE {
            let sample = if frame % 48 < 24 { i16::MIN } else { i16::MAX };
            bytes.extend_from_slice(&sample.to_le_bytes());
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
    }
    bytes.resize(44 + data_len as usize, 0);
    std::fs::write(&path, bytes).expect("native PCM WAV");
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut track = sample_track(index, title);
            track.path = path.to_string_lossy().into_owned();
            track.container = "wav".into();
            track.codec = "pcm_s16le".into();
            track.sample_rate = Some(i64::from(SAMPLE_RATE));
            track.channels = Some(2);
            track.duration_ms = i64::from(SECONDS) * 1000;
            seed_one_track(state, cx, track)
        })
    })
}

#[track_caller]
pub(super) fn transport(
    boot: &Boot,
    cx: &mut TestAppContext,
    command: impl FnOnce(&mut WorkbenchState, &mut Context<WorkbenchState>),
    status: PlayerStatus,
    track: Option<i64>,
) {
    cx.update(|cx| boot.state.update(cx, command));
    until(cx, |cx| {
        cx.read(|cx| {
            let player = plugin_host(boot.state.read(cx), None).services().player(cx);
            player.committed && player.status == status && player.track_id() == track
        })
    });
}

#[track_caller]
pub(super) fn wait_for_signal(
    cx: &mut TestAppContext,
    tap: &AudioTap,
    loud: bool,
) -> AudioTapSnapshot {
    let mut snapshot = AudioTapSnapshot::default();
    until(cx, |_| {
        tap.read_snapshot(TapPoint::PreFader, 4096, &mut snapshot);
        snapshot.stream_state == TapStreamState::Active
            && snapshot.samples.len() >= 2048
            && if loud {
                snapshot
                    .samples
                    .iter()
                    .any(|sample| sample.abs() >= 1.0 - 1.0e-6)
            } else {
                snapshot.samples.iter().all(|sample| sample.abs() < 0.002)
            }
    });
    snapshot
}
