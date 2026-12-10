//! Progressive track metadata extraction, separate spec badges, and wrapping renderer.

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _};
use gpui_kit::{
    App, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rems,
    Role, SharedString, Styled as _, div, prelude::FluentBuilder as _,
};
use rv_audio::PlayerStateSnapshot;
use rv_core::TrackRow;
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::{BadgeVariant, MarqueeText, MonoButton, StatusBadge};
use rv_ui_kit::format::format_codec_label;
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::PlayerDisplay;
use crate::layout::InfoTier;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AudioSpecs {
    pub(crate) format: Option<String>,
    pub(crate) bit_depth: Option<String>,
    pub(crate) sample_rate: Option<String>,
    pub(crate) bitrate: Option<String>,
    pub(crate) is_cue: bool,
}

const SPEC_FORMAT_ID: &str = "player-spec-format";
const SPEC_BIT_DEPTH_ID: &str = "player-spec-bit-depth";
const SPEC_SAMPLE_RATE_ID: &str = "player-spec-sample-rate";
const SPEC_BITRATE_ID: &str = "player-spec-bitrate";
const SPEC_CUE_ID: &str = "player-spec-cue";
const TRANSCODE_BADGE_ID: &str = "player-transcode-badge";

/// Reads the player snapshot first and falls back to the loaded library row.
pub(crate) fn extract_audio_specs(
    state: &PlayerStateSnapshot,
    row: Option<&TrackRow>,
) -> AudioSpecs {
    let container = state
        .container
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            row.map(|row| row.container.trim())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or("");
    let codec = state
        .codec
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            row.map(|row| row.codec.trim())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or("");

    AudioSpecs {
        format: known_codec_label(&format_codec_label(container, codec, false)),
        bit_depth: first_positive(state.bit_depth, row.and_then(|row| row.bit_depth))
            .map(|depth| format!("{depth}-bit")),
        sample_rate: first_positive(state.sample_rate, row.and_then(|row| row.sample_rate))
            .and_then(format_sample_rate),
        bitrate: first_positive(state.bitrate, row.and_then(|row| row.bitrate))
            .map(|bitrate| format!("{bitrate} kbps")),
        is_cue: row.is_some_and(|row| row.cue_path.is_some()),
    }
}

/// `—`, an empty label and an unknown codec never become a badge.
fn known_codec_label(label: &str) -> Option<String> {
    let label = label.trim();
    (!label.is_empty() && label != "—" && !label.eq_ignore_ascii_case("unknown"))
        .then(|| label.to_owned())
}

fn first_positive(primary: Option<i64>, fallback: Option<i64>) -> Option<i64> {
    primary
        .filter(|value| *value > 0)
        .or(fallback.filter(|value| *value > 0))
}

/// `44.1 kHz`, `96 kHz` or `2.8 MHz`; non-positive rates have no badge.
pub(crate) fn format_sample_rate(sample_rate_hz: i64) -> Option<String> {
    if sample_rate_hz <= 0 {
        return None;
    }
    if sample_rate_hz >= 1_000_000 {
        let mhz = trim_fraction(&format!("{:.1}", sample_rate_hz as f64 / 1_000_000.0));
        return Some(format!("{mhz} MHz"));
    }
    let khz = sample_rate_hz as f64 / 1_000.0;
    let text = if (khz - khz.round()).abs() < 1e-6 {
        format!("{}", khz.round() as i64)
    } else {
        trim_fraction(&format!("{khz:.1}"))
    };
    Some(format!("{text} kHz"))
}

/// Drops the trailing `.0` that `{:.1}` always prints.
fn trim_fraction(text: &str) -> String {
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `All Melody (2018)` when a year exists, otherwise just the album.
fn album_display(album: Option<&str>, year: Option<i64>) -> Option<String> {
    let album = album.map(str::trim).filter(|album| !album.is_empty())?;
    Some(match year.filter(|year| *year > 0) {
        Some(year) => format!("{album} ({year})"),
        None => album.to_owned(),
    })
}

fn spec_badge(id: &'static str, label: String, theme: MonoTheme) -> StatusBadge {
    StatusBadge::new(id, label, BadgeVariant::Neutral, theme).mono(true)
}

/// Smallest info column that fits the widest operational badge pair on one line.
pub(crate) const MIN_OP_ROW_WIDTH: Pixels = gpui_kit::px(170.);
/// Approximate advance of one Latin/Cyrillic/Arabic character in the `FONT_SIZE_XS`
/// pill font. Estimation only: used to decide how many rows the actual pills need.
const BADGE_CHAR_W: f32 = 6.6;
/// Approximate advance of one CJK / kana / hangul character (full-width glyph).
const BADGE_WIDE_CHAR_W: f32 = 11.0;
/// Pill chrome either side of the label (`SPACE_6` padding each side).
const BADGE_PILL_PAD_W: f32 = 12.0;
/// `Tag` paints `border_1()`: one physical pixel on each side, not scaled by `rem`.
const BADGE_BORDER_W: f32 = 2.0;
/// Headroom for SF Mono / DejaVu Sans Mono advances versus the Latin estimate.
const BADGE_WIDTH_SAFETY_FACTOR: f32 = 1.06;

/// Whether `CUE` or the transcoding/loading pill needs a row.
pub(crate) fn has_operational_badges(display: &PlayerDisplay) -> bool {
    display.audio_specs.is_cue || display.transcode_badge.is_some()
}

/// Whether the separate spec pills (`format`, depth, rate, bitrate) are present.
pub(crate) fn has_spec_badges(display: &PlayerDisplay, show_bitrate: bool) -> bool {
    let specs = &display.audio_specs;
    specs.format.is_some()
        || specs.bit_depth.is_some()
        || specs.sample_rate.is_some()
        || (show_bitrate && specs.bitrate.is_some())
}

pub(crate) fn has_badges(display: &PlayerDisplay, show_specs: bool, show_bitrate: bool) -> bool {
    (show_specs && has_spec_badges(display, show_bitrate)) || has_operational_badges(display)
}

/// Estimated pill width: character advances plus the pill chrome.
fn estimated_badge_width(label: &str) -> f32 {
    label
        .chars()
        .map(|c| {
            if (c as u32) >= 0x2E80 {
                BADGE_WIDE_CHAR_W
            } else {
                BADGE_CHAR_W
            }
        })
        .sum::<f32>()
        + BADGE_PILL_PAD_W
}

/// Estimated width of the spec pills that would actually render, including the physical
/// border and a small monospace safety factor. `px(0.)` when none of those pills exist.
/// Operational CUE / transcode pills are not included: they live in the info column.
pub(crate) fn estimate_spec_badges_width(
    display: &PlayerDisplay,
    show_bitrate: bool,
    rem_size: Pixels,
) -> Pixels {
    let specs = &display.audio_specs;
    let mut labels = Vec::new();
    if let Some(label) = specs.format.as_deref() {
        labels.push(label);
    }
    if let Some(label) = specs.bit_depth.as_deref() {
        labels.push(label);
    }
    if let Some(label) = specs.sample_rate.as_deref() {
        labels.push(label);
    }
    if show_bitrate && let Some(label) = specs.bitrate.as_deref() {
        labels.push(label);
    }
    if labels.is_empty() {
        return gpui_kit::px(0.);
    }
    let scale = f32::from(rem_size) / rv_core::REM_BASE_PX;
    let gap = f32::from(metrics::SPACE_4.to_pixels(rem_size));
    let mut total = 0.0;
    for (index, label) in labels.iter().enumerate() {
        if index > 0 {
            total += gap;
        }
        total +=
            (estimated_badge_width(label) * scale + BADGE_BORDER_W) * BADGE_WIDTH_SAFETY_FACTOR;
    }
    gpui_kit::px(total)
}

/// Estimates how many wrapped rows the pills actually present in `display` need inside
/// `available_width`. `0` when there is no pill at all. Never hardcode a worst-case row
/// count: a normal FLAC track fits one row even on a small deck.
pub(crate) fn estimate_spec_badge_rows(
    display: &PlayerDisplay,
    show_bitrate: bool,
    available_width: Pixels,
    rem_size: Pixels,
) -> usize {
    let specs = &display.audio_specs;
    let labels = [
        specs.format.as_deref(),
        specs.bit_depth.as_deref(),
        specs.sample_rate.as_deref(),
        show_bitrate.then_some(specs.bitrate.as_deref()).flatten(),
        specs.is_cue.then_some("CUE"),
        display.transcode_badge.as_deref(),
    ];
    let labels: Vec<&str> = labels.into_iter().flatten().collect();
    if labels.is_empty() {
        return 0;
    }
    let available = f32::from(available_width).max(1.0);
    // Advances below are calibrated at the 16 px rem; pills scale with the root size.
    let scale = f32::from(rem_size) / rv_core::REM_BASE_PX;
    let gap = f32::from(metrics::SPACE_4.to_pixels(rem_size));
    let mut rows = 1;
    let mut used = 0.0;
    for label in labels {
        let width = estimated_badge_width(label) * scale;
        if used > 0.0 && used + gap + width > available {
            rows += 1;
            used = width;
        } else {
            if used > 0.0 {
                used += gap;
            }
            used += width;
        }
    }
    rows
}

/// Separate spec pills (never one merged string) and, when requested, the operational
/// CUE / transcoding pills, wrapping cleanly when the pane is narrow.
pub(crate) fn render_spec_badges(
    display: &PlayerDisplay,
    show_bitrate: bool,
    centered: bool,
    wrap: bool,
    include_operations: bool,
    theme: MonoTheme,
    cx: &App,
) -> impl IntoElement {
    render_badge_row(
        display,
        true,
        show_bitrate,
        include_operations,
        "player-spec-badges",
        centered,
        wrap,
        theme,
        cx,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "one badge renderer serves spec rows, operational rows and centred decks"
)]
fn render_badge_row(
    display: &PlayerDisplay,
    show_specs: bool,
    show_bitrate: bool,
    include_operations: bool,
    row_id: &'static str,
    centered: bool,
    wrap: bool,
    theme: MonoTheme,
    cx: &App,
) -> impl IntoElement {
    let specs = &display.audio_specs;
    // An operational-only row owns the full column so the long localized transcoding
    // pill can ellipsize instead of pushing the pane past its trailing edge.
    let fill = wrap || centered || !show_specs;
    let mut row = div()
        .id(row_id)
        .test_support()
        .min_w_0()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_4)
        // Inside a vertical info column the row owns the full width; in a horizontal
        // right zone it must shrink-wrap its pills so sibling controls keep their size.
        .when(fill, |row| row.w_full())
        .when(!wrap && !centered, |row| row.flex_shrink_0())
        .when(!show_specs, |row| row.overflow_hidden())
        .when(wrap, |row| row.flex_wrap())
        .when(centered, |row| row.justify_center());

    if show_specs {
        if let Some(format) = specs.format.clone() {
            row = row.child(spec_badge(SPEC_FORMAT_ID, format, theme));
        }
        if let Some(bit_depth) = specs.bit_depth.clone() {
            row = row.child(spec_badge(SPEC_BIT_DEPTH_ID, bit_depth, theme));
        }
        if let Some(sample_rate) = specs.sample_rate.clone() {
            row = row.child(spec_badge(SPEC_SAMPLE_RATE_ID, sample_rate, theme));
        }
        if show_bitrate && let Some(bitrate) = specs.bitrate.clone() {
            row = row.child(spec_badge(SPEC_BITRATE_ID, bitrate, theme));
        }
    }
    if include_operations {
        if specs.is_cue {
            row = row
                .child(StatusBadge::new(SPEC_CUE_ID, "CUE", BadgeVariant::Cue, theme).mono(true));
        }
        if let Some(badge) = display.transcode_badge.clone() {
            // The pill keeps its own ellipsis; the wrapper lets it shrink to the column.
            row = row.child(div().min_w_0().flex_shrink(1.0).overflow_hidden().child(
                StatusBadge::new(TRANSCODE_BADGE_ID, badge, BadgeVariant::Cue, theme),
            ));
        }
    }
    row
}

/// Line height of the single-line marquee title at `title_size`, in pixels at `rem_size`.
pub(crate) fn title_line_height(title_size: Rems, rem_size: Pixels) -> Pixels {
    let size = title_size.to_pixels(rem_size);
    if size >= metrics::FONT_SIZE_LG.to_pixels(rem_size) {
        metrics::LINE_HEIGHT_MD.to_pixels(rem_size)
    } else if size >= metrics::FONT_SIZE_SM.to_pixels(rem_size) {
        metrics::LINE_HEIGHT_SM.to_pixels(rem_size)
    } else {
        metrics::LINE_HEIGHT_XS.to_pixels(rem_size)
    }
}

/// Downgrades the desired info tier and wrap budget so the rendered column never exceeds
/// `budget`. `badge_rows` reserves that many `CONTROL_H_XS` rows for CUE/transcoding or
/// spec pills, `max_wrap_lines` caps the metadata rows the stage can afford. The title is
/// always single-line, so its height plus the badge block and a fixed gap cushion are
/// subtracted first and the remaining rows are shared by the wrapping metadata lines.
pub(crate) fn fit_info(
    desired: InfoTier,
    badge_rows: usize,
    budget: Pixels,
    title_size: Rems,
    max_wrap_lines: usize,
    rem_size: Pixels,
) -> (InfoTier, usize) {
    let title = title_line_height(title_size, rem_size);
    let badges = if badge_rows == 0 {
        gpui_kit::px(0.)
    } else {
        metrics::CONTROL_H_XS.to_pixels(rem_size) * badge_rows as f32
            + metrics::SPACE_4.to_pixels(rem_size) * badge_rows.saturating_sub(1) as f32
    };
    let cushion = metrics::SPACE_2.to_pixels(rem_size) * 3.0;
    let remaining = (budget - title - badges - cushion).max(gpui_kit::px(0.));
    let line = metrics::LINE_HEIGHT_XS.to_pixels(rem_size);
    let rows = (f32::from(remaining) / f32::from(line)).floor() as usize;
    let cap = max_wrap_lines.max(1);
    match desired {
        InfoTier::TitleOnly => (InfoTier::TitleOnly, 0),
        InfoTier::CombinedSubtitle => {
            if rows >= 1 {
                (InfoTier::CombinedSubtitle, rows.min(2).min(cap))
            } else {
                (InfoTier::TitleOnly, 0)
            }
        }
        // Two metadata lines (artist + album) share the remaining rows, so a line can
        // only wrap when the budget holds another full row for its sibling.
        InfoTier::SplitArtistAlbum | InfoTier::FullWithSpecs => {
            if rows >= 2 {
                (desired, (rows / 2).max(1).min(cap).min(3))
            } else if rows >= 1 {
                (InfoTier::CombinedSubtitle, 1)
            } else {
                (InfoTier::TitleOnly, 0)
            }
        }
    }
}

/// Progressive track info: only the title scrolls; artist, album, subtitle and badges
/// wrap within their line budget. Never renders queue information.
#[expect(
    clippy::too_many_arguments,
    reason = "the layout plan drives each stage"
)]
pub(crate) fn render_track_info(
    display: &PlayerDisplay,
    tier: InfoTier,
    title_size: Rems,
    centered: bool,
    max_wrap_lines: usize,
    show_specs_here: bool,
    show_bitrate: bool,
    show_op_inline: bool,
    host: &PluginHost,
    theme: MonoTheme,
    cx: &App,
) -> impl IntoElement {
    let max_lines = max_wrap_lines.max(1);
    let mut info = div()
        .id("player-track-info")
        .test_support()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_2)
        .when(centered, |info| info.items_center())
        .child(render_title(display, title_size, centered, host, theme));

    match tier {
        InfoTier::TitleOnly => {}
        InfoTier::CombinedSubtitle => {
            info = info.child(wrapping_line(
                "player-subtitle",
                &display.subtitle,
                max_lines,
                centered,
                theme.fg_3,
                cx,
            ));
        }
        InfoTier::SplitArtistAlbum | InfoTier::FullWithSpecs => {
            info = info.child(wrapping_line(
                "player-artist",
                &display.artist,
                max_lines,
                centered,
                theme.fg_3,
                cx,
            ));
            if let Some(album) = album_display(display.album.as_deref(), display.year) {
                info = info.child(wrapping_line(
                    "player-album",
                    &album,
                    max_lines,
                    centered,
                    theme.fg_3,
                    cx,
                ));
            }
        }
    }

    // CUE and transcoding/loading stay visible in every tier, whether the spec pills live
    // here or in a right-hand zone.
    if (show_specs_here || show_op_inline) && has_badges(display, show_specs_here, show_bitrate) {
        let row_id = if show_specs_here {
            "player-spec-badges"
        } else {
            "player-ops-badges"
        };
        // Spec pills may wrap onto a second line; the operational-only row must stay one
        // line tall because its vertical budget is a single `CONTROL_H_XS` row.
        info = info.child(render_badge_row(
            display,
            show_specs_here,
            show_bitrate,
            true,
            row_id,
            centered,
            show_specs_here,
            theme,
            cx,
        ));
    }

    info
}

fn render_title(
    display: &PlayerDisplay,
    title_size: Rems,
    centered: bool,
    host: &PluginHost,
    theme: MonoTheme,
) -> impl IntoElement {
    let locate_tip = rv_i18n::t(display.locale, "player.locateTrack");
    let track_id = display.track_id;
    let worklist_id = display.active_worklist_id;
    let host = host.clone();
    let aria = SharedString::from(format!("{}: {locate_tip}", display.title));

    MonoButton::bare("player-title")
        .focus_ring()
        .on_press(move |_window, cx| {
            if let Some(track_id) = track_id {
                host.services().locate_track(track_id, worklist_id, cx);
            }
        })
        .build_base(&theme)
        .role(Role::Link)
        .accessibility_label(aria)
        .w_full()
        .min_w_0()
        .rounded(metrics::RADIUS_SM)
        .text_size(title_size)
        .text_color(theme.fg)
        .hover(|style| style.underline())
        .child(
            MarqueeText::new(
                "player-title-marquee",
                display.title.clone(),
                title_size,
                theme.fg,
                theme.bg,
            )
            .active(display.playing)
            .font_weight(FontWeight::MEDIUM)
            .centered(centered)
            .rtl(display.rtl),
        )
}

/// A non-scrolling metadata line clamped to `max_wrap_lines` rows so extreme metadata can
/// never push the transport controls out of the pane.
fn wrapping_line(
    id: &'static str,
    text: &str,
    max_wrap_lines: usize,
    centered: bool,
    color: Hsla,
    cx: &App,
) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .w_full()
        .min_w_0()
        .whitespace_normal()
        .line_clamp(max_wrap_lines.max(1))
        .overflow_hidden()
        .max_h(metrics::LINE_HEIGHT_XS * max_wrap_lines as f32)
        .line_height(metrics::LINE_HEIGHT_XS)
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(color)
        .when(centered, |line| line.text_center())
        .when(!centered, |line| line.text_start(cx))
        .child(SharedString::from(text.to_owned()))
        .test_text(SharedString::from(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;

    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        App, AppContext as _, Context, Entity, IntoElement, Render, RenderImage, SharedString,
        Size, TestAppContext, Window, div, px, size,
    };
    use rv_app::AppService;
    use rv_audio::{PlayerStateSnapshot, PlayerStatus};
    use rv_core::{ColorThemeId, Locale, PlaybackMode, TabRecord, ThemePreference, TrackRow};
    use rv_plugin_api::{
        HostEventBus, HostServices, Invocation, KeepAliveId, KeepAliveKind, MenuContext,
        PlayerSnapshot, PluginHost, ResolvedTrackMenuItem, TabVisibility,
    };
    use rv_ui_kit::components::ToastTone;
    use rv_ui_kit::theme::{MonoTheme, metrics};
    use tokio::task::AbortHandle;

    fn track_row() -> TrackRow {
        TrackRow {
            id: 7,
            title: Some("All Melody".into()),
            artist: Some("Nils Frahm".into()),
            album: Some("All Melody".into()),
            album_artist: None,
            codec: "flac".into(),
            container: "flac".into(),
            duration_ms: 60_000,
            bitrate: Some(2840),
            sample_rate: Some(96_000),
            bit_depth: Some(24),
            channels: Some(2),
            genre: None,
            has_cover: false,
            cover_hash: None,
            missing: false,
            scan_error: false,
            year: Some(2018),
            track_no: None,
            track_total: None,
            disc_no: None,
            disc_total: None,
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size_bytes: 1,
            mtime: 1,
            added_at: String::new(),
            writable: true,
            path: "/music/all-melody.flac".into(),
        }
    }

    fn state() -> PlayerStateSnapshot {
        PlayerStateSnapshot {
            container: Some("flac".into()),
            codec: Some("flac".into()),
            bit_depth: Some(24),
            sample_rate: Some(96_000),
            bitrate: Some(2840),
            ..PlayerStateSnapshot::default()
        }
    }

    #[test]
    fn audio_specs_extracts_separate_format_bit_depth_sample_rate_bitrate_and_cue() {
        let mut row = track_row();
        row.cue_path = Some("/music/all-melody.cue".into());
        let specs = extract_audio_specs(&state(), Some(&row));
        assert_eq!(specs.format.as_deref(), Some("FLAC"));
        assert_eq!(specs.bit_depth.as_deref(), Some("24-bit"));
        assert_eq!(specs.sample_rate.as_deref(), Some("96 kHz"));
        assert_eq!(specs.bitrate.as_deref(), Some("2840 kbps"));
        assert!(specs.is_cue);

        // DSD (2.8 MHz) and its container name.
        let dsd = PlayerStateSnapshot {
            container: Some("dsf".into()),
            codec: Some("dsd_lsbf_planar".into()),
            bit_depth: Some(1),
            sample_rate: Some(2_822_400),
            bitrate: None,
            ..PlayerStateSnapshot::default()
        };
        let specs = extract_audio_specs(&dsd, None);
        assert_eq!(specs.format.as_deref(), Some("DSF"));
        assert_eq!(specs.bit_depth.as_deref(), Some("1-bit"));
        assert_eq!(specs.sample_rate.as_deref(), Some("2.8 MHz"));
        assert_eq!(specs.bitrate, None);
        assert!(!specs.is_cue);

        // CD rate keeps one decimal.
        assert_eq!(format_sample_rate(44_100).as_deref(), Some("44.1 kHz"));
        assert_eq!(format_sample_rate(96_000).as_deref(), Some("96 kHz"));
        assert_eq!(format_sample_rate(11_025).as_deref(), Some("11 kHz"));
        assert_eq!(format_sample_rate(0), None);
        assert_eq!(format_sample_rate(-44_100), None);

        // Unknown / empty / zero values are omitted, never rendered as `UNKNOWN`, `—` or `0`.
        let unknown = PlayerStateSnapshot {
            container: Some(String::new()),
            codec: Some("unknown".into()),
            bit_depth: Some(0),
            sample_rate: Some(0),
            bitrate: Some(0),
            ..PlayerStateSnapshot::default()
        };
        let specs = extract_audio_specs(&unknown, None);
        assert_eq!(specs, AudioSpecs::default());
    }

    #[test]
    fn estimate_spec_badge_rows_uses_the_actual_pills_not_a_worst_case() {
        let mut plain = display();
        plain.transcode_badge = None;
        plain.audio_specs.is_cue = false;

        // FLAC + 24-bit + 96 kHz + 2840 kbps fits one 228px row with room to spare.
        let rem = px(rv_core::REM_BASE_PX);
        assert_eq!(
            estimate_spec_badge_rows(&plain, true, px(228.), rem),
            1,
            "a normal 4-pill FLAC track stays on one row"
        );
        // Without the bitrate the same pills still fit.
        assert_eq!(estimate_spec_badge_rows(&plain, false, px(150.), rem), 1);
        // The full four-pill set no longer fits 150px.
        assert_eq!(estimate_spec_badge_rows(&plain, true, px(150.), rem), 2);

        // A six-pill CUE + transcoding track wraps onto three rows in a 196px column.
        assert_eq!(estimate_spec_badge_rows(&display(), true, px(196.), rem), 3);

        // No pills at all reserves no badge row.
        let mut empty = plain;
        empty.audio_specs = AudioSpecs::default();
        assert_eq!(estimate_spec_badge_rows(&empty, true, px(228.), rem), 0);
    }

    #[test]
    fn estimate_spec_badges_width_scales_with_rem_and_drops_bitrate() {
        let mut plain = display();
        plain.transcode_badge = None;
        plain.audio_specs.is_cue = false;
        let widths: Vec<f32> = [14.0, 16.0, 18.0, 20.0]
            .into_iter()
            .map(|rem| f32::from(estimate_spec_badges_width(&plain, true, px(rem))))
            .collect();
        assert!(
            widths[0] < widths[1] && widths[1] < widths[2] && widths[2] < widths[3],
            "badge width must grow with rem size, got {widths:?}"
        );
        let without = f32::from(estimate_spec_badges_width(&plain, false, px(16.0)));
        assert!(
            without < widths[1],
            "hiding bitrate must narrow the row: {without} vs {}",
            widths[1]
        );
        assert!(without > 0.0);
        let mut empty = plain;
        empty.audio_specs = AudioSpecs::default();
        assert_eq!(estimate_spec_badges_width(&empty, true, px(16.0)), px(0.));
    }

    #[test]
    fn album_display_appends_year_only_when_present_and_omits_queue_info() {
        assert_eq!(
            album_display(Some("All Melody"), Some(2018)).as_deref(),
            Some("All Melody (2018)")
        );
        assert_eq!(
            album_display(Some("All Melody"), None).as_deref(),
            Some("All Melody")
        );
        assert_eq!(
            album_display(Some("All Melody"), Some(0)).as_deref(),
            Some("All Melody")
        );
        assert_eq!(album_display(Some("   "), Some(2018)), None);
        assert_eq!(album_display(None, Some(2018)), None);
    }

    /// Host used only for `PluginHost` plumbing; metadata rendering never calls it.
    struct DummyHost;

    macro_rules! unused_services {
        ($(fn $name:ident(&self $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)?;)*) => {
            $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? {
                unreachable!("unused test host service: {}", stringify!($name))
            })*
        };
    }

    impl HostServices for DummyHost {
        unused_services! {
            fn app(&self, _cx: &App) -> Arc<AppService>;
            fn tokio(&self, _cx: &App) -> tokio::runtime::Handle;
            fn locale(&self, _cx: &App) -> Locale;
            fn theme(&self, _cx: &App) -> MonoTheme;
            fn is_rtl(&self, _cx: &App) -> bool;
            fn note_text_editing(&self, _active: bool, _cx: &mut App);
            fn pane_size(&self, _tab_id: &str, _window: &Window, _cx: &App) -> Size<gpui_kit::Pixels>;
            fn cover_thumbnail(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> Option<Arc<RenderImage>>;
            fn cover_full(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> rv_plugin_api::CoverLoad;
            fn open_cover_lightbox(&self, _track_id: i64, _title: String, _subtitle: Option<String>, _window: &mut Window, _cx: &mut App);
            fn events(&self, _cx: &App) -> Entity<HostEventBus>;
            fn notify_plugin_settings_changed(&self, _plugin: &'static str, _cx: &mut App);
            fn tab(&self, _tab_id: &str, _cx: &App) -> Option<TabRecord>;
            fn set_tab_state(&self, _tab_id: &str, _state: gpui_kit::private::serde_json::Value, _cx: &mut App);
            fn set_tab_state_quiet(&self, _tab_id: &str, _state: gpui_kit::private::serde_json::Value, _cx: &mut App);
            fn set_tab_state_and_title(&self, _tab_id: &str, _state: gpui_kit::private::serde_json::Value, _title: Option<String>, _cx: &mut App);
            fn set_tab_title(&self, _tab_id: &str, _title: Option<String>, _cx: &mut App);
            fn drafts_changed(&self, _cx: &mut App);
            fn has_running_tab(&self, _entry_id: &str, _run_id: &str, _cx: &App) -> bool;
            fn rebind_tab_run_id(&self, _tab_id: &str, _new_run_id: String, _cx: &mut App) -> bool;
            fn launch_default(&self, _entry_id: &'static str, _cx: &mut App);
            fn close_tab(&self, _tab_id: &str, _cx: &mut App);
            fn tab_visibility(&self, _tab_id: &str, _cx: &App) -> TabVisibility;
            fn acquire_keep_alive(&self, _tab_id: &str, _kind: KeepAliveKind, _ttl: Duration, _cx: &mut App) -> KeepAliveId;
            fn renew_keep_alive(&self, _id: KeepAliveId, _ttl: Duration, _cx: &mut App) -> bool;
            fn release_keep_alive(&self, _id: KeepAliveId, _cx: &mut App);
            fn register_tab_task(&self, _tab_id: &str, _abort: AbortHandle, _cancel: Option<Box<dyn FnOnce() + Send>>, _keep_alive: Option<KeepAliveId>, _cx: &mut App) -> u64;
            fn unregister_tab_task(&self, _task_id: u64, _cx: &mut App);
            fn worklists(&self, _cx: &App) -> Vec<rv_core::WorklistSummary>;
            fn active_worklist_id(&self, _cx: &App) -> Option<i64>;
            fn selected_track_ids(&self, _cx: &App) -> Arc<[i64]>;
            fn active_track_id(&self, _cx: &App) -> Option<i64>;
            fn cached_track_title(&self, _track_id: i64, _cx: &App) -> Option<String>;
            fn locate_track(&self, _track_id: i64, _worklist_id: Option<i64>, _cx: &mut App);
            fn import_paths_to_worklist(&self, _paths: Vec<String>, _worklist_id: Option<i64>, _cx: &mut App);
            fn reload_library(&self, _cx: &mut App);
            fn last_edit_batch_id(&self, _cx: &App) -> Option<i64>;
            fn set_last_edit_batch_id(&self, _id: Option<i64>, _cx: &mut App);
            fn reload_after_write(&self, _cx: &mut App);
            fn modal_open(&self, _cx: &App) -> bool;
            fn open_settings_page(&self, _plugin: &'static str, _page: &'static str, _cx: &mut App);
            fn bump_ai_catalog(&self, _cx: &mut App);
            fn native_dialogs_enabled(&self, _cx: &App) -> bool;
            fn player(&self, _cx: &App) -> PlayerSnapshot;
            fn seek_or_play_track(&self, _track_id: i64, _seconds: f64, _cx: &mut App);
            fn run_plugin_command(&self, _plugin: &'static str, _command: &'static str, _invocation: Invocation, _cx: &mut App);
            fn push_toast(&self, _message: String, _tone: ToastTone, _cx: &mut App);
            fn track_menu_items(&self, _ctx: &MenuContext, _cx: &App) -> Vec<ResolvedTrackMenuItem>;
            fn set_selection(&self, _worklist_id: Option<i64>, _selected_ids: Arc<[i64]>, _active_id: Option<i64>, _cx: &mut App);
            fn search_query(&self, _cx: &App) -> Option<SharedString>;
        }
    }

    fn display() -> crate::PlayerDisplay {
        crate::PlayerDisplay {
            track_id: Some(7),
            status: PlayerStatus::Playing,
            has_track: true,
            has_queue: true,
            playing: true,
            has_error: false,
            error_message: String::new(),
            title: "The Long and Winding Title That Keeps Going and Going".into(),
            artist: "Nils Frahm".into(),
            album: Some("All Melody".into()),
            year: Some(2018),
            subtitle: "Nils Frahm · All Melody".into(),
            stopped_label: "Stopped".into(),
            transcode_badge: Some("Transcoding preview".into()),
            audio_specs: AudioSpecs {
                format: Some("FLAC".into()),
                bit_depth: Some("24-bit".into()),
                sample_rate: Some("96 kHz".into()),
                bitrate: Some("2840 kbps".into()),
                is_cue: true,
            },
            has_cover: false,
            cover_image: None,
            lightbox_label: "Preview cover".into(),
            dismiss_label: "Dismiss".into(),
            mode: PlaybackMode::Sequential,
            volume_gain: 1.0,
            muted: false,
            active_worklist_id: Some(1),
            rtl: false,
            locale: Locale::EnUs,
        }
    }

    struct InfoHarness {
        display: crate::PlayerDisplay,
        tier: crate::layout::InfoTier,
        host: PluginHost,
        theme: MonoTheme,
    }

    impl Render for InfoHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .p(metrics::SPACE_4)
                .child(render_track_info(
                    &self.display,
                    self.tier,
                    metrics::FONT_SIZE_MD,
                    false,
                    2,
                    self.tier == crate::layout::InfoTier::FullWithSpecs,
                    true,
                    true,
                    &self.host,
                    self.theme,
                    cx,
                ))
        }
    }

    struct SpecBadgesHarness {
        display: crate::PlayerDisplay,
        theme: MonoTheme,
    }

    impl Render for SpecBadgesHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .p(metrics::SPACE_4)
                .child(render_spec_badges(
                    &self.display,
                    true,
                    false,
                    false,
                    true,
                    self.theme,
                    cx,
                ))
        }
    }

    #[gpui_kit::test]
    fn right_zone_spec_badges_stay_separate_pills(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(gpui_kit::init);
        let display = display();
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(120.))),
            move |_, cx| cx.new(|_| SpecBadgesHarness { display, theme }),
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            for id in [
                SPEC_FORMAT_ID,
                SPEC_BIT_DEPTH_ID,
                SPEC_SAMPLE_RATE_ID,
                SPEC_BITRATE_ID,
                SPEC_CUE_ID,
                TRANSCODE_BADGE_ID,
            ] {
                window.find(id);
            }
        })
        .expect("render spec badges");
    }

    /// Mirrors `bar.rs`'s `player-right`: a horizontal zone whose spec pills sit beside a
    /// fixed-width sibling (the inline volume slider) that must never shrink.
    struct RightZoneHarness {
        display: crate::PlayerDisplay,
        theme: MonoTheme,
    }

    impl Render for RightZoneHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p(metrics::SPACE_4).child(
                div()
                    .id("player-right")
                    .w(px(640.))
                    .flex_shrink_0()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(render_spec_badges(
                        &self.display,
                        true,
                        false,
                        false,
                        true,
                        self.theme,
                        cx,
                    ))
                    .child(
                        div()
                            .id("player-volume-inline")
                            .test_support()
                            .w(px(120.))
                            .h(px(24.)),
                    ),
            )
        }
    }

    #[gpui_kit::test]
    fn right_zone_spec_badges_shrink_wrap_beside_fixed_width_sibling(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(gpui_kit::init);
        let display = display();
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(720.), px(120.))),
            move |_, cx| cx.new(|_| RightZoneHarness { display, theme }),
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            for (id, label) in [
                (SPEC_FORMAT_ID, "FLAC"),
                (SPEC_BIT_DEPTH_ID, "24-bit"),
                (SPEC_SAMPLE_RATE_ID, "96 kHz"),
                (SPEC_BITRATE_ID, "2840 kbps"),
            ] {
                assert_eq!(
                    window.find(id).label(),
                    Some(label),
                    "spec badge {id} keeps its own label"
                );
            }

            let volume = window.find("player-volume-inline");
            let pills = window.find("player-spec-badges");
            assert_eq!(
                volume.bounds().size.width,
                px(120.),
                "fixed-width sibling keeps its full width beside the pills"
            );
            assert!(
                pills.bounds().size.width < px(640.),
                "badge row shrink-wraps to its pills instead of taking 100% of the zone: {:?}",
                pills.bounds()
            );
            assert!(
                pills.bounds().right() <= volume.bounds().left(),
                "badge row {:?} overlaps the fixed-width sibling {:?}",
                pills.bounds(),
                volume.bounds()
            );
        })
        .expect("render right zone");
    }

    #[gpui_kit::test]
    fn tier_one_through_three_keep_operational_badges_and_render_no_queue_text(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(gpui_kit::init);

        for tier in [
            crate::layout::InfoTier::CombinedSubtitle,
            crate::layout::InfoTier::SplitArtistAlbum,
            crate::layout::InfoTier::FullWithSpecs,
        ] {
            let display = display();
            let host = PluginHost::new(Rc::new(DummyHost), Some(SharedString::from("player")));
            let (window, _) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(420.), px(320.))),
                move |_, cx| {
                    cx.new(|_| InfoHarness {
                        display,
                        tier,
                        host,
                        theme,
                    })
                },
            );

            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find("player-title");
                window.find("player-title-marquee");
                // Operational badges stay visible in every tier.
                window.find("player-spec-cue");
                window.find("player-transcode-badge");
                match tier {
                    crate::layout::InfoTier::CombinedSubtitle => {
                        window.find("player-subtitle");
                        assert!(window.try_find("player-artist").is_none());
                    }
                    crate::layout::InfoTier::SplitArtistAlbum => {
                        window.find("player-artist");
                        window.find("player-album");
                        assert!(window.try_find("player-spec-format").is_none());
                    }
                    crate::layout::InfoTier::FullWithSpecs => {
                        window.find("player-artist");
                        window.find("player-album");
                        window.find("player-spec-format");
                        window.find("player-spec-bit-depth");
                        window.find("player-spec-sample-rate");
                        window.find("player-spec-bitrate");
                    }
                    crate::layout::InfoTier::TitleOnly => {}
                }

                let runs = texts(window);
                if matches!(
                    tier,
                    crate::layout::InfoTier::SplitArtistAlbum
                        | crate::layout::InfoTier::FullWithSpecs
                ) {
                    assert!(
                        runs.iter().any(|run| run.text() == "All Melody (2018)"),
                        "album line carries the year; painted: {:?}",
                        runs.iter().map(|run| run.text()).collect::<Vec<_>>()
                    );
                }
                assert!(
                    !runs
                        .iter()
                        .any(|run| run.text().to_ascii_lowercase().contains("queue")),
                    "metadata never renders queue info"
                );
            })
            .expect("render metadata tier");
        }
    }
}
