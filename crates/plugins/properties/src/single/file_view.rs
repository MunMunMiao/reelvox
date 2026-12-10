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
        let unknown = || self.host.t("inspector.technical.unknown", cx);
        let replay = track
            .tags
            .iter()
            .filter(|(key, _)| key.to_uppercase().starts_with("REPLAYGAIN_"))
            .map(|(key, values)| format!("{key}={}", values.join("; ")))
            .collect::<Vec<_>>()
            .join(", ");
        let replay = if replay.is_empty() { unknown() } else { replay };
        let mut rows = vec![
            (
                "container",
                self.host.t("inspector.technical.container", cx),
                track.row.container.to_uppercase(),
            ),
            (
                "codec",
                self.host.t("inspector.technical.codec", cx),
                if js_trim(&track.row.codec).is_empty() {
                    unknown()
                } else {
                    track.row.codec.clone()
                },
            ),
            (
                "duration",
                self.host.t("inspector.technical.duration", cx),
                format_duration(track.row.duration_ms),
            ),
            (
                "bitrate",
                self.host.t("inspector.technical.bitrate", cx),
                track
                    .row
                    .bitrate
                    .map(|value| format!("{value} {}", self.host.t("inspector.unit.kbps", cx)))
                    .unwrap_or_else(unknown),
            ),
            (
                "sample-rate",
                self.host.t("inspector.technical.sampleRate", cx),
                track
                    .row
                    .sample_rate
                    .map(|value| {
                        format!(
                            "{:.1} {}",
                            value as f64 / 1000.,
                            self.host.t("inspector.unit.kilohertz", cx)
                        )
                    })
                    .unwrap_or_else(unknown),
            ),
            (
                "bit-depth",
                self.host.t("inspector.technical.bitDepth", cx),
                track
                    .row
                    .bit_depth
                    .map(|bits| {
                        self.host.t_args(
                            "inspector.technical.bitDepthBits",
                            &[("bits", &bits.to_string())],
                            cx,
                        )
                    })
                    .unwrap_or_else(unknown),
            ),
            (
                "channels",
                self.host.t("inspector.technical.channels", cx),
                track
                    .row
                    .channels
                    .map(|value| value.to_string())
                    .unwrap_or_else(unknown),
            ),
            (
                "size",
                self.host.t("inspector.technical.size", cx),
                format_bytes(track.row.size_bytes),
            ),
            ("replaygain", "ReplayGain".to_owned(), replay),
            (
                "writable",
                self.host.t("inspector.technical.writable", cx),
                if track.row.writable {
                    self.host.t("inspector.technical.writableValue", cx)
                } else {
                    self.host.t("inspector.technical.readOnlyValue", cx)
                },
            ),
        ];
        let mut grid = div()
            .grid()
            .grid_cols(form_grid_cols(width))
            .gap_2()
            .font_family(rv_ui_kit::theme::mono_font_family(cx))
            .font_features(tabular_font_features());
        if let Some(cue) = &track.row.cue_path {
            rows.push((
                "cue-path",
                self.host.t("inspector.file.cuePath", cx),
                cue.clone(),
            ));
            if let Some(index) = track.row.cue_track_no {
                rows.push((
                    "cue-index",
                    self.host.t("inspector.file.cueIndex", cx),
                    index.to_string(),
                ));
            }
        }
        for (index, (id, label, value)) in rows.into_iter().enumerate() {
            grid = grid.child(
                grid_cell(index, form_grid_cols(width), cx)
                    .min_w(px(0.))
                    .child(spec_line(
                        &format!("track-spec-{id}-{tab_id}"),
                        label,
                        value,
                        theme,
                    )),
            );
        }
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
