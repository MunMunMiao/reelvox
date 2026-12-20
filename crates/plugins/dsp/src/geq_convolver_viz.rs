//! Vertical Graphic EQ `±12 dB` faders (`VerticalFaderBank`) and Convolver impulse decay
//! envelope visualization (`PlotCanvas`).

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Rems, SharedString, StatefulInteractiveElement as _, Styled as _, div, px, rems,
};
use rv_components::{
    PlotCanvas, PlotPainter, PlotPoint, PlotTextAlign, SurfaceCard, VerticalFader,
    VerticalFaderBank,
};
use rv_core::{
    ConvolverConfig, GRAPHIC_EQ_10_FREQS_HZ, GRAPHIC_EQ_31_FREQS_HZ, GraphicEqBandCount,
    GraphicEqConfig,
};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::MonoTheme;

use crate::model::DspSharedModel;
use crate::rta_peq_canvas::format_freq_short;

const GEQ_FADER_TRACK_H: Pixels = px(128.);
const CONVOLVER_CANVAS_H: Rems = rems(88. / rv_core::REM_BASE_PX);
const CONVOLVER_PAD_X: f32 = 10.0;
const CONVOLVER_PAD_Y: f32 = 10.0;
const CONVOLVER_SAMPLES: usize = 72;
const CONVOLVER_EMPTY_FONT_PX: Pixels = px(11.);

pub(crate) const GEQ_BAND_SLIDER_IDS: [&str; 31] = [
    "dsp-geq-band-0",
    "dsp-geq-band-1",
    "dsp-geq-band-2",
    "dsp-geq-band-3",
    "dsp-geq-band-4",
    "dsp-geq-band-5",
    "dsp-geq-band-6",
    "dsp-geq-band-7",
    "dsp-geq-band-8",
    "dsp-geq-band-9",
    "dsp-geq-band-10",
    "dsp-geq-band-11",
    "dsp-geq-band-12",
    "dsp-geq-band-13",
    "dsp-geq-band-14",
    "dsp-geq-band-15",
    "dsp-geq-band-16",
    "dsp-geq-band-17",
    "dsp-geq-band-18",
    "dsp-geq-band-19",
    "dsp-geq-band-20",
    "dsp-geq-band-21",
    "dsp-geq-band-22",
    "dsp-geq-band-23",
    "dsp-geq-band-24",
    "dsp-geq-band-25",
    "dsp-geq-band-26",
    "dsp-geq-band-27",
    "dsp-geq-band-28",
    "dsp-geq-band-29",
    "dsp-geq-band-30",
];

/// Renders the accessible vertical `±12 dB` Graphic EQ fader bank (`VerticalFaderBank`).
pub(crate) fn render_vertical_geq_faders(
    model: Entity<DspSharedModel>,
    cfg: &GraphicEqConfig,
    theme: MonoTheme,
) -> AnyElement {
    let freqs: &[f64] = match cfg.band_count {
        GraphicEqBandCount::Bands10 => &GRAPHIC_EQ_10_FREQS_HZ,
        GraphicEqBandCount::Bands31 => &GRAPHIC_EQ_31_FREQS_HZ,
    };

    let faders: Vec<VerticalFader> = freqs
        .iter()
        .enumerate()
        .map(|(idx, &hz)| {
            let gain = match cfg.band_count {
                GraphicEqBandCount::Bands10 => cfg.gains_10_db.get(idx).copied().unwrap_or(0.0),
                GraphicEqBandCount::Bands31 => cfg.gains_31_db.get(idx).copied().unwrap_or(0.0),
            };
            let freq_str = format_freq_short(hz);
            let gain_short = if gain.abs() < 0.05 {
                "0.0".to_owned()
            } else {
                format!("{gain:+.1}")
            };
            let m = model.clone();
            VerticalFader::new(
                GEQ_BAND_SLIDER_IDS[idx],
                freq_str,
                gain as f32,
                -12.0,
                12.0,
                theme,
            )
            .value_label(gain_short)
            .default_value(0.0)
            .step(0.5)
            .track_height(GEQ_FADER_TRACK_H)
            .on_change(move |next_db, _, cx| {
                m.update(cx, |state, cx| {
                    state.set_geq_band_gain(idx, f64::from(next_db), true, cx);
                });
            })
        })
        .collect();

    let bank = VerticalFaderBank::new("dsp-geq-faders", faders, theme);
    if cfg.band_count == GraphicEqBandCount::Bands31 {
        div()
            .id("dsp-geq-faders-scroll")
            .test_support()
            .w_full()
            .min_w_0()
            .overflow_x_scroll()
            .child(bank)
            .into_any_element()
    } else {
        bank.into_any_element()
    }
}

fn hash_ir_seed(path: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn paint_convolver_envelope(
    painter: &mut PlotPainter<'_>,
    has_ir: bool,
    seed: u64,
    mix_percent: u8,
    gain_trim_db: f64,
    empty_label: &str,
    theme: MonoTheme,
) {
    let (w, h) = painter.size();
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    let plot_x = CONVOLVER_PAD_X;
    let plot_w = (w - CONVOLVER_PAD_X * 2.0).max(1.0);
    let plot_y = CONVOLVER_PAD_Y;
    let plot_h = (h - CONVOLVER_PAD_Y * 2.0).max(1.0);
    let mid_y = plot_y + plot_h * 0.5;
    let half_h = plot_h * 0.44;

    // Reference time-grid verticals (0%, 25%, 50%, 75%, 100%).
    for step in 0..=4 {
        let gx = plot_x + plot_w * (step as f32 / 4.0);
        painter.stroke_line(
            PlotPoint { x: gx, y: plot_y },
            PlotPoint {
                x: gx,
                y: plot_y + plot_h,
            },
            1.0,
            theme.border.opacity(0.45),
        );
    }
    // Center 0-amplitude axis.
    painter.stroke_line(
        PlotPoint {
            x: plot_x,
            y: mid_y,
        },
        PlotPoint {
            x: plot_x + plot_w,
            y: mid_y,
        },
        1.0,
        theme.border_strong.opacity(0.6),
    );

    if !has_ir {
        painter.draw_text(
            PlotPoint {
                x: plot_x + plot_w * 0.5,
                y: mid_y - 6.0,
            },
            empty_label,
            CONVOLVER_EMPTY_FONT_PX,
            theme.fg_3,
            PlotTextAlign::Center,
        );
        return;
    }

    let mix_scale = (f32::from(mix_percent) / 100.0).clamp(0.12, 1.0);
    let trim_scale = 10.0_f32.powf((gain_trim_db as f32) / 40.0).clamp(0.25, 1.2);
    let amp_scale = (mix_scale * trim_scale).clamp(0.15, 1.0);
    let decay_rate = 3.2 + ((seed % 19) as f32) * 0.14;

    let mut upper = Vec::with_capacity(CONVOLVER_SAMPLES);
    let mut lower = Vec::with_capacity(CONVOLVER_SAMPLES);

    for i in 0..CONVOLVER_SAMPLES {
        let t = i as f32 / (CONVOLVER_SAMPLES - 1) as f32;
        let x = plot_x + t * plot_w;
        // Direct Dirac spike at t=0 + early reflections + smooth exponential RT60 tail.
        let base_decay = (-decay_rate * t).exp();
        let ripple_hash = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add((i as u64).wrapping_mul(1442695040888963407));
        let modulation = if i == 0 {
            1.0
        } else if i < 10 {
            0.55 + ((ripple_hash >> 32) as f32 / u32::MAX as f32) * 0.45
        } else {
            0.72 + ((ripple_hash >> 32) as f32 / u32::MAX as f32) * 0.28
        };
        let amp = (base_decay * modulation * amp_scale * half_h).max(0.5);
        upper.push(PlotPoint { x, y: mid_y - amp });
        lower.push(PlotPoint { x, y: mid_y + amp });

        if i % 2 == 0 {
            painter.stroke_line(
                PlotPoint { x, y: mid_y - amp },
                PlotPoint { x, y: mid_y + amp },
                1.0,
                theme.accent.opacity(0.32),
            );
        }
    }

    let mut poly = Vec::with_capacity(CONVOLVER_SAMPLES * 2);
    poly.extend_from_slice(&upper);
    for pt in lower.iter().rev() {
        poly.push(*pt);
    }
    painter.fill_polygon(&poly, theme.accent.opacity(0.16));
    painter.stroke_polyline(&upper, 1.4, theme.accent);
    painter.stroke_polyline(&lower, 1.4, theme.accent.opacity(0.75));
}

/// Renders the compact Convolver impulse decay envelope visualization (`PlotCanvas`).
pub(crate) fn render_convolver_envelope_canvas(
    host: &PluginHost,
    cfg: &ConvolverConfig,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let has_ir = cfg.ir_path.is_some();
    let seed = cfg.ir_path.as_deref().map(hash_ir_seed).unwrap_or(0);
    let mix_percent = cfg.mix_percent;
    let gain_trim_db = cfg.gain_trim_db;
    let empty_label = SharedString::from(host.t("dsp.ir.none", cx).to_owned());
    let a11y_label = SharedString::from(host.t("dsp.ir.file", cx).to_owned());

    SurfaceCard::code(theme)
        .id("dsp-ir-envelope-card")
        .bg(theme.brand_tile_bg)
        .w_full()
        .h(CONVOLVER_CANVAS_H)
        .overflow_hidden()
        .child(
            PlotCanvas::new("dsp-ir-envelope-canvas", move |painter| {
                paint_convolver_envelope(
                    painter,
                    has_ir,
                    seed,
                    mix_percent,
                    gain_trim_db,
                    empty_label.as_ref(),
                    theme,
                );
            })
            .bg(theme.brand_tile_bg)
            .a11y_label(a11y_label),
        )
        .into_any_element()
}
