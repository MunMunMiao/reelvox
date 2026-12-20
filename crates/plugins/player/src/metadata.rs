//! Progressive track metadata and wrapping renderer (title, artist, album, and CUE/loading operational status).

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _};
use gpui_kit::{
    App, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rems,
    SharedString, Styled as _, div, prelude::FluentBuilder as _,
};
use rv_components::{BadgeVariant, MarqueeText, StatusBadge};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::PlayerDisplay;
use crate::layout::InfoTier;

const SPEC_CUE_ID: &str = "player-spec-cue";
const LOADING_BADGE_ID: &str = "player-loading-badge";

/// Smallest info column that fits the widest operational badge pair on one line.
pub(crate) const MIN_OP_ROW_WIDTH: Pixels = gpui_kit::px(170.);

/// `All Melody (2018)` when a year exists, otherwise just the album.
pub(crate) fn album_display(album: Option<&str>, year: Option<i64>) -> Option<String> {
    let album = album.map(str::trim).filter(|album| !album.is_empty())?;
    Some(match year.filter(|year| *year > 0) {
        Some(year) => format!("{album} ({year})"),
        None => album.to_owned(),
    })
}

/// Whether `CUE` or the loading pill needs an operational row.
pub(crate) fn has_operational_badges(display: &PlayerDisplay) -> bool {
    display.is_cue || display.loading_badge.is_some()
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
/// `budget`. `badge_rows` reserves `CONTROL_H_XS` rows for operational CUE/loading pills,
/// and `max_wrap_lines` caps the metadata rows the stage can afford.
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
        InfoTier::SplitArtistAlbum => {
            if rows >= 2 {
                (
                    InfoTier::SplitArtistAlbum,
                    (rows / 2).max(1).min(cap).min(3),
                )
            } else if rows >= 1 {
                (InfoTier::CombinedSubtitle, 1)
            } else {
                (InfoTier::TitleOnly, 0)
            }
        }
    }
}

/// Progressive track info: only the title scrolls; artist, album, subtitle and operational
/// CUE / loading badges wrap within their line budget. Signal/format chain lives in the
/// permanent 24px bottom status bar, never in the player block.
pub(crate) fn render_track_info(
    display: &PlayerDisplay,
    tier: InfoTier,
    title_size: Rems,
    centered: bool,
    max_wrap_lines: usize,
    show_op_inline: bool,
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
        .child(render_title(display, title_size, centered, theme));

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
        InfoTier::SplitArtistAlbum => {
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

    if show_op_inline && has_operational_badges(display) {
        info = info.child(render_operational_badges(display, centered, theme, cx));
    }

    info
}

fn render_operational_badges(
    display: &PlayerDisplay,
    centered: bool,
    theme: MonoTheme,
    cx: &App,
) -> impl IntoElement {
    let mut row = div()
        .id("player-ops-badges")
        .test_support()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_4)
        .when(centered, |row| row.justify_center());

    if display.is_cue {
        row = row.child(StatusBadge::new(SPEC_CUE_ID, "CUE", BadgeVariant::Cue, theme).mono(true));
    }
    if let Some(badge) = display.loading_badge.clone() {
        row = row.child(div().min_w_0().flex_shrink(1.0).overflow_hidden().child(
            StatusBadge::new(LOADING_BADGE_ID, badge, BadgeVariant::Cue, theme),
        ));
    }
    row
}

fn render_title(
    display: &PlayerDisplay,
    title_size: Rems,
    centered: bool,
    theme: MonoTheme,
) -> impl IntoElement {
    div()
        .id("player-title")
        .test_support()
        .w_full()
        .min_w_0()
        .text_size(title_size)
        .text_color(theme.fg)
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
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, Render, TestAppContext, Window, div, px, size,
    };
    use rv_audio::PlayerStatus;
    use rv_core::{ColorThemeId, Locale, PlaybackMode, ThemePreference};
    use rv_ui_kit::theme::{MonoTheme, metrics};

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

    fn display() -> crate::PlayerDisplay {
        crate::PlayerDisplay {
            track_id: Some(7),
            status: PlayerStatus::Playing,
            has_track: true,
            has_queue: true,
            playing: true,
            has_error: false,
            error_message: String::new(),
            title: "All Melody".into(),
            artist: "Nils Frahm".into(),
            album: Some("All Melody".into()),
            year: Some(2018),
            subtitle: "Nils Frahm · All Melody".into(),
            stopped_label: String::new(),
            loading_badge: Some("Loading track…".into()),
            is_cue: true,
            has_cover: false,
            cover_image: None,
            cover_focus: None,
            lightbox_label: String::new(),
            dismiss_label: String::new(),
            mode: PlaybackMode::Sequential,
            volume_gain: 1.0,
            muted: false,
            volume_locked: false,
            volume_lock_reason: None,
            rtl: false,
            locale: Locale::EnUs,
        }
    }

    struct TrackInfoHarness {
        tier: InfoTier,
        show_op_inline: bool,
    }

    impl Render for TrackInfoHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = MonoTheme::resolve(ColorThemeId::default(), ThemePreference::Dark, true);
            div().w(px(360.)).h(px(160.)).child(render_track_info(
                &display(),
                self.tier,
                metrics::FONT_SIZE_MD,
                false,
                2,
                self.show_op_inline,
                theme,
                cx,
            ))
        }
    }

    #[gpui_kit::test]
    fn track_info_omits_signal_format_badges_and_locate_link(cx: &mut TestAppContext) {
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(160.))),
            |_, cx| {
                cx.new(|_| TrackInfoHarness {
                    tier: InfoTier::SplitArtistAlbum,
                    show_op_inline: true,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("player-title");
            window.find("player-artist");
            window.find("player-album");
            window.find("player-ops-badges");
            window.find(SPEC_CUE_ID);
            window.find(LOADING_BADGE_ID);
            assert!(window.try_find("player-spec-format").is_none());
            assert!(window.try_find("player-spec-bit-depth").is_none());
            assert!(window.try_find("player-spec-sample-rate").is_none());
            assert!(window.try_find("player-spec-bitrate").is_none());
            assert!(window.try_find("player-signal-path-trigger").is_none());
            let painted: Vec<String> = texts(window)
                .into_iter()
                .map(|t| t.text().to_owned())
                .collect();
            assert!(
                !painted
                    .iter()
                    .any(|t| t.contains("FLAC") || t.contains("kHz"))
            );
        })
        .expect("render track info");
    }
}
