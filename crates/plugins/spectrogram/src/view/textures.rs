//! Synchronous incremental GPU texture building and axis/frame metrics for `SpectrogramView`.

use gpui_kit::{App, Context};
use rv_audio::{
    SpectrogramChannelMode, SpectrogramData, SpectrogramFreqScale, SpectrogramTimeAlign,
};
use rv_core::SpectrogramPaletteChoice;

use super::{SpectrogramView, TRACK_TEXTURE_H, TRACK_TEXTURE_W};
use crate::colormap::{self, TextureParams};
use crate::render::{self, FrameData, RenderTrackInfo};
use crate::slot::TrackSlot;
use crate::state::{CompareLayout, common_max_hz, effective_channel_mode, resolve_compare_pair};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TextureSignature {
    data_revision: u64,
    track_count: usize,
    palette: SpectrogramPaletteChoice,
    floor_db: i32,
    ceiling_db: i32,
    freq_scale: SpectrogramFreqScale,
    channel_mode: SpectrogramChannelMode,
    cap_24khz: bool,
    light_plot: bool,
    max_hz_bits: u32,
    aligned_bits: u64,
    expected_hash: u64,
    compare_layout: CompareLayout,
    time_align: SpectrogramTimeAlign,
    compare_pair: (usize, usize),
}

fn expected_durations_hash(slots: &[TrackSlot]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for slot in slots {
        for word in [
            slot.track_id as u64,
            u64::from(slot.is_partial),
            slot.expected_duration_sec().to_bits(),
        ] {
            hash ^= word;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

impl SpectrogramView {
    pub(crate) fn aligned_duration(&self) -> f64 {
        if self.slots.len() >= 2 {
            self.slots
                .iter()
                .filter(|slot| slot.data.is_some())
                .map(TrackSlot::expected_duration_sec)
                .filter(|duration| duration.is_finite())
                .fold(0.0_f64, f64::max)
                .max(0.0)
        } else {
            self.slots
                .first()
                .filter(|slot| slot.data.is_some())
                .map_or(0.0, TrackSlot::expected_duration_sec)
        }
    }

    pub(crate) fn track_time_scale(&self, track_index: usize, tracks: &[RenderTrackInfo]) -> f64 {
        let compare = tracks.len() >= 2;
        match self.config.time_align {
            SpectrogramTimeAlign::Normalized => tracks
                .get(track_index)
                .map_or(0.0, |track| track.duration_sec.max(0.0)),
            SpectrogramTimeAlign::Seconds if compare => self.aligned_duration().max(0.0),
            SpectrogramTimeAlign::Seconds => tracks
                .get(track_index)
                .map_or(0.0, |track| track.duration_sec.max(0.0)),
        }
    }

    pub(crate) fn max_hz(&self) -> f32 {
        let datas: Vec<&SpectrogramData> = self
            .slots
            .iter()
            .filter_map(|slot| slot.data.as_deref())
            .collect();
        common_max_hz(&datas, self.config.cap_24khz)
    }

    pub(crate) fn render_tracks(&self, cx: &App) -> Vec<RenderTrackInfo> {
        let mode = effective_channel_mode(&self.config, self.slots.len());
        self.slots
            .iter()
            .map(|slot| {
                let (lane_count, lane_labels, nyquist_hz, duration_sec) = match slot.data.as_deref()
                {
                    Some(data) => (
                        data.lane_count(mode).max(1),
                        data.lane_labels(mode),
                        data.nyquist_hz(),
                        slot.expected_duration_sec(),
                    ),
                    None => (1, vec![""], 0.0, 0.0),
                };
                RenderTrackInfo {
                    track_id: slot.track_id,
                    title: slot.display_title(&self.host, cx),
                    specs: slot.specs(self.config.show_diagnostics, &self.host, cx),
                    lane_count,
                    lane_labels,
                    nyquist_hz,
                    duration_sec,
                    textures: slot.textures.clone(),
                    reveal_frac: if slot.data.is_some() {
                        slot.visual_reveal
                    } else {
                        1.0
                    },
                    status: slot.error.clone(),
                }
            })
            .collect()
    }

    pub(super) fn build_frame(&self, cx: &App) -> FrameData {
        let theme = self.host.services().theme(cx);
        let config = self.config;
        let compare = self.slots.len() >= 2;
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        let light_plot = config.is_light_plot(theme.is_dark, diff);
        let mut overlay = theme.spectrogram_overlay(light_plot);
        if !light_plot {
            overlay.bg = theme.brand_tile_bg;
        }
        FrameData {
            tracks: self.render_tracks(cx),
            overlay,
            config,
            viewport: self.viewport,
            wipe_pos: self.wipe_pos,
            max_hz: self.max_hz(),
            aligned_duration: self.aligned_duration(),
            playing: self.playing_time,
            hover: self.hover.map(|hover| (hover.time_norm as f32, hover.hz)),
            colorbar: self.colorbar_texture.clone(),
            diff_texture: self.diff_texture.clone(),
        }
    }

    fn texture_signature(&self, cx: &App) -> TextureSignature {
        let theme = self.host.services().theme(cx);
        let config = &self.config;
        let compare = self.slots.len() >= 2;
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        let light_plot = config.is_light_plot(theme.is_dark, diff);
        let aligned = if compare {
            self.aligned_duration()
        } else {
            0.0
        };
        TextureSignature {
            data_revision: self.data_revision,
            track_count: self.slots.len(),
            palette: config.palette,
            floor_db: config.floor_db,
            ceiling_db: config.ceiling_db,
            freq_scale: config.freq_scale,
            channel_mode: effective_channel_mode(config, self.slots.len()),
            cap_24khz: config.cap_24khz,
            light_plot,
            max_hz_bits: self.max_hz().to_bits(),
            aligned_bits: aligned.to_bits(),
            expected_hash: expected_durations_hash(&self.slots),
            compare_layout: config.compare_layout,
            time_align: config.time_align,
            compare_pair: resolve_compare_pair(config, self.slots.len()),
        }
    }

    pub(super) fn ensure_textures(&mut self, cx: &mut Context<Self>) {
        let signature = self.texture_signature(cx);
        if self.texture_signature.as_ref() == Some(&signature) {
            return;
        }
        self.texture_signature = Some(signature);
        self.rebuild_textures(cx);
    }

    fn rebuild_textures(&mut self, cx: &mut Context<Self>) {
        self.texture_generation = self.texture_generation.wrapping_add(1);
        let theme = self.host.services().theme(cx);
        let config = self.config;
        let compare = self.slots.len() >= 2;
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        let light_plot = config.is_light_plot(theme.is_dark, diff);
        let mode = effective_channel_mode(&config, self.slots.len());
        let max_hz = self.max_hz();
        let duration = self.aligned_duration();
        let new_colorbar = render::build_colorbar_texture(config.palette, light_plot, diff);
        if let Some(old) = self.colorbar_texture.replace(new_colorbar) {
            cx.drop_image(old, None);
        }
        if !diff && let Some(old) = self.diff_texture.take() {
            cx.drop_image(old, None);
        }

        if self.slots.iter().all(|slot| slot.data.is_none()) {
            return;
        }

        for slot in &mut self.slots {
            let Some(data) = slot.data.clone() else {
                continue;
            };
            let expected = slot.expected_duration_sec();
            let params = TextureParams {
                width: TRACK_TEXTURE_W,
                height: TRACK_TEXTURE_H,
                max_hz,
                total_duration_sec: Some(if compare { duration } else { expected }),
                expected_track_duration_sec: slot.is_partial.then_some(expected),
                config,
                light_theme: light_plot,
            };
            let textures = colormap::update_track_textures_incremental(
                &data,
                mode,
                &params,
                !slot.is_partial,
                &mut slot.lane_buffers,
            );
            for old in std::mem::take(&mut slot.textures) {
                cx.drop_image(old, None);
            }
            slot.textures = textures;
        }

        if diff {
            let (a, b) = resolve_compare_pair(&config, self.slots.len());
            let data_a = self.slots.get(a).and_then(|slot| slot.data.as_deref());
            let data_b = self.slots.get(b).and_then(|slot| slot.data.as_deref());
            if let (Some(data_a), Some(data_b)) = (data_a, data_b) {
                let params = TextureParams {
                    width: TRACK_TEXTURE_W,
                    height: TRACK_TEXTURE_H,
                    max_hz,
                    total_duration_sec: Some(duration),
                    expected_track_duration_sec: None,
                    config,
                    light_theme: light_plot,
                };
                let texture = colormap::build_diff_texture(data_a, data_b, mode, &params);
                if let Some(old) = self.diff_texture.replace(texture) {
                    cx.drop_image(old, None);
                }
            }
        }
    }

    pub(super) fn drop_textures(&mut self, cx: &mut App) {
        self.texture_generation = self.texture_generation.wrapping_add(1);
        self.texture_signature = None;
        for slot in &mut self.slots {
            slot.lane_buffers.clear();
            for image in slot.textures.drain(..) {
                cx.drop_image(image, None);
            }
        }
        if let Some(image) = self.diff_texture.take() {
            cx.drop_image(image, None);
        }
        if let Some(image) = self.colorbar_texture.take() {
            cx.drop_image(image, None);
        }
    }
}
