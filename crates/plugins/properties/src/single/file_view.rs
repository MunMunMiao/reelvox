//! File and technical-details section.
use rv_ui_kit::components::MonoButton;

use super::*;
use gpui_kit::px;
use rv_ui_kit::theme::{metrics, tabular_font_features};

impl SingleView {
    pub(super) fn render_file(
        &self,
        track: &TrackDetail,
        tab_id: &str,
        theme: rv_ui_kit::theme::MonoTheme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let t = |key: &str| self.host.t(key, cx);
        let unknown = || t("inspector.technical.unknown");
        let row = &track.row;
        let replay = track
            .tags
            .iter()
            .filter(|(key, _)| key.to_uppercase().starts_with("REPLAYGAIN_"))
            .map(|(key, values)| format!("{key}={}", values.join("; ")))
            .collect::<Vec<_>>()
            .join(", ");
        let mut rows = vec![
            (
                "container",
                t("inspector.technical.container"),
                row.container.to_uppercase(),
            ),
            (
                "codec",
                t("inspector.technical.codec"),
                if js_trim(&row.codec).is_empty() {
                    unknown()
                } else {
                    row.codec.clone()
                },
            ),
            (
                "duration",
                t("inspector.technical.duration"),
                format_duration(row.duration_ms),
            ),
            (
                "bitrate",
                t("inspector.technical.bitrate"),
                row.bitrate
                    .map_or_else(unknown, |v| format!("{v} {}", t("inspector.unit.kbps"))),
            ),
            (
                "sample-rate",
                t("inspector.technical.sampleRate"),
                row.sample_rate.map_or_else(unknown, |v| {
                    format!("{:.1} {}", v as f64 / 1000., t("inspector.unit.kilohertz"))
                }),
            ),
            (
                "bit-depth",
                t("inspector.technical.bitDepth"),
                row.bit_depth.map_or_else(unknown, |bits| {
                    self.host.t_args(
                        "inspector.technical.bitDepthBits",
                        &[("bits", &bits.to_string())],
                        cx,
                    )
                }),
            ),
            (
                "channels",
                t("inspector.technical.channels"),
                row.channels.map_or_else(unknown, |v| v.to_string()),
            ),
            (
                "size",
                t("inspector.technical.size"),
                format_bytes(row.size_bytes),
            ),
            (
                "replaygain",
                "ReplayGain".to_owned(),
                if replay.is_empty() { unknown() } else { replay },
            ),
            (
                "writable",
                t("inspector.technical.writable"),
                t(if row.writable {
                    "inspector.technical.writableValue"
                } else {
                    "inspector.technical.readOnlyValue"
                }),
            ),
        ];
        if let Some(cue) = &row.cue_path {
            rows.push(("cue-path", t("inspector.file.cuePath"), cue.clone()));
            if let Some(index) = row.cue_track_no {
                rows.push(("cue-index", t("inspector.file.cueIndex"), index.to_string()));
            }
        }
        let cols = form_grid_cols(width);
        let grid = div()
            .grid()
            .grid_cols(cols)
            .gap_2()
            .font_family(rv_ui_kit::theme::mono_font_family(cx))
            .font_features(tabular_font_features())
            .children(
                rows.into_iter()
                    .enumerate()
                    .map(|(index, (id, label, value))| {
                        grid_cell(index, cols, cx).min_w(px(0.)).child(spec_line(
                            &format!("track-spec-{id}-{tab_id}"),
                            label,
                            value,
                            theme,
                        ))
                    }),
            );
        let path = track.row.path.clone();
        let pane = cx.entity();
        let reveal_pane = pane.clone();
        let reveal_label = if cfg!(target_os = "macos") {
            self.host.t("inspector.action.revealMac", cx)
        } else {
            self.host.t("inspector.action.revealOther", cx)
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(grid)
            .child(
                div()
                    .id(SharedString::from(format!("track-path-{tab_id}")))
                    .test_support()
                    .aria_label(SharedString::from(path.clone()))
                    .font_family(rv_ui_kit::theme::mono_font_family(cx))
                    .text_size(metrics::FONT_SIZE_XS)
                    .child(path),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap_1()
                    .child(
                        MonoButton::new(
                            SharedString::from(format!("track-copy-path-{tab_id}")),
                            self.host.t("inspector.action.copyPath", cx),
                        )
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .icon(Icon::new(IconName::Copy))
                        .on_click(move |_event, _window, cx| {
                            pane.update(cx, |this, cx| this.copy_path(cx));
                        }),
                    )
                    .child(
                        MonoButton::new(
                            SharedString::from(format!("track-reveal-{tab_id}")),
                            reveal_label,
                        )
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .icon(Icon::new(IconName::FolderOpen))
                        .on_click(move |_event, _window, cx| {
                            reveal_pane.update(cx, |this, cx| this.reveal(cx));
                        }),
                    ),
            )
            .into_any_element()
    }
}

fn spec_line(
    id: &str,
    label: String,
    value: String,
    theme: rv_ui_kit::theme::MonoTheme,
) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .min_w(px(0.))
        .child(div().text_color(theme.fg_3).child(label))
        .child(
            div()
                .id(SharedString::from(id.to_owned()))
                .test_support()
                .aria_label(SharedString::from(value.clone()))
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(value),
        )
}
