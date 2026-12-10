//! Cover thumbnail with an optional preview action.
use super::button::MonoButton;

use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::assets::IconName;
use gpui_kit::base::{TestSupportExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, IntoElement, MouseButton, ObjectFit, ParentElement, Pixels, RenderImage, RenderOnce,
    SharedString, Styled, Window, div, img, px,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

thread_local! {
    /// Element ids by `(track, edge)`: a table of 100 rows renders 100 covers per frame, and
    /// formatting two ids each time allocated on every scroll frame.
    static COVER_IDS: RefCell<HashMap<(i64, u32), (SharedString, SharedString)>> =
        RefCell::new(HashMap::new());
}

/// `cover-{track}-{side}` and `cover-focus-{track}-{side}`, formatted once per cover.
fn cover_ids(track_id: i64, side: f32) -> (SharedString, SharedString) {
    COVER_IDS.with(|ids| {
        let mut ids = ids.borrow_mut();
        if ids.len() >= 4_096 {
            ids.clear();
        }
        ids.entry((track_id, side.to_bits()))
            .or_insert_with(|| {
                (
                    SharedString::from(format!("cover-{track_id}-{side}")),
                    SharedString::from(format!("cover-focus-{track_id}-{side}")),
                )
            })
            .clone()
    })
}

/// Cover box size. Pixel sizes and radii match `track-cover.tsx`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverSize {
    Xs,
    Sm,
    Md,
    Lg,
    Xl,
    /// Fluid side chosen by responsive layout code. Quantized to an even pixel count so
    /// `COVER_IDS` stays bounded.
    Custom(u16),
}

impl CoverSize {
    /// Quantizes a fluid side to the nearest even pixel count, clamped to `16..=u16::MAX`.
    /// Non-finite input falls back to the minimum.
    pub fn custom_px(side: f32) -> Self {
        let side = if side.is_finite() { side } else { 16.0 };
        Self::Custom(
            ((side.clamp(16.0, f32::from(u16::MAX)) / 2.0).round() as u16)
                .saturating_mul(2)
                .max(16),
        )
    }

    /// The rendered square side, after quantization for [`Self::Custom`].
    pub fn side_px(self) -> Pixels {
        px(self.side_f32())
    }

    fn side_f32(self) -> f32 {
        match self {
            Self::Xs => 20.0,
            Self::Sm => 40.0,
            Self::Md => 44.0,
            Self::Lg => 96.0,
            Self::Xl => 128.0,
            Self::Custom(side) => f32::from(side),
        }
    }

    fn metrics(self) -> (f32, f32) {
        match self {
            Self::Xs => (20.0, rv_core::RADIUS_2XS),
            Self::Sm => (40.0, rv_core::RADIUS_MD),
            Self::Md => (44.0, rv_core::RADIUS_MD),
            Self::Lg => (96.0, rv_core::RADIUS_MD),
            Self::Xl => (128.0, rv_core::RADIUS_MD),
            Self::Custom(side) => {
                let side = f32::from(side);
                let radius = if side >= 120.0 {
                    rv_core::RADIUS_LG
                } else if side >= 32.0 {
                    rv_core::RADIUS_MD
                } else {
                    rv_core::RADIUS_2XS
                };
                (side, radius)
            }
        }
    }
}

type PreviewHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Artwork for one track.
#[derive(IntoElement)]
pub struct CoverArt {
    track_id: i64,
    image: Option<Arc<RenderImage>>,
    cleared: bool,
    size: CoverSize,
    label: Option<SharedString>,
    preview: Option<(SharedString, bool, PreviewHandler)>,
    theme: MonoTheme,
}

impl fmt::Debug for CoverArt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CoverArt")
            .field("track_id", &self.track_id)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl CoverArt {
    pub fn new(
        track_id: i64,
        image: Option<Arc<RenderImage>>,
        size: CoverSize,
        theme: MonoTheme,
    ) -> Self {
        Self {
            track_id,
            image,
            cleared: false,
            size,
            label: None,
            preview: None,
            theme,
        }
    }

    pub fn cleared(mut self, cleared: bool) -> Self {
        self.cleared = cleared;
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Adds a preview button whose availability is supplied by the caller.
    pub fn on_preview(
        mut self,
        label: impl Into<SharedString>,
        enabled: bool,
        handler: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.preview = Some((label.into(), enabled, Rc::new(handler)));
        self
    }
}

impl RenderOnce for CoverArt {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (side, radius) = self.size.metrics();
        let image = self.image.filter(|_| !self.cleared);
        let (id, focus_id) = cover_ids(self.track_id, side);
        let body = cover_body(image, self.cleared, side, self.theme);
        let frame = div()
            .w(px(side))
            .h(px(side))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(radius))
            .bg(self.theme.bg_subtle)
            .border_1()
            .border_color(self.theme.border)
            .overflow_hidden()
            .text_color(self.theme.fg_3);
        let Some((label, enabled, open_preview)) = self.preview else {
            return frame
                .id(id)
                .when_some(self.label, |frame, label| frame.aria_label(label))
                .child(body)
                .test_support()
                .into_any_element();
        };
        let focus = window
            .use_keyed_state(focus_id, cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focus_ring = self.theme.focus;
        MonoButton::bare(id)
            .build_base(&self.theme)
            .track_focus(&focus)
            .w(px(side))
            .h(px(side))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(radius))
            .overflow_hidden()
            .bg(self.theme.bg_subtle)
            .text_color(self.theme.fg_3)
            .border_1()
            .border_color(self.theme.border)
            .focus_visible(move |style| style.border_color(focus_ring))
            .role(gpui_kit::Role::Button)
            .disabled(!enabled)
            .accessibility_label(label)
            .hover(|style| {
                style
                    .bg(self.theme.bg_hover)
                    .border_color(self.theme.border_strong)
            })
            .child(body)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                // Do not focus the cover button on pointer clicks so no accent border
                // appears around footer/gallery artwork when opening or closing previews.
                window.prevent_default();
                cx.stop_propagation();
            })
            .when(enabled, |button| {
                let click_preview = Rc::clone(&open_preview);
                button
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        click_preview(window, cx);
                    })
                    .on_a11y_action(gpui_kit::accesskit::Action::Click, move |_, window, cx| {
                        open_preview(window, cx)
                    })
            })
            .into_any_element()
    }
}

fn cover_body(
    image: Option<Arc<RenderImage>>,
    cleared: bool,
    side: f32,
    theme: MonoTheme,
) -> gpui_kit::AnyElement {
    if let Some(image) = image {
        img(image)
            .size_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element()
    } else {
        let icon_size = (side * 0.36).round().clamp(10.0, 56.0);
        div()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.fg_3)
            .child(
                Icon::new(if cleared {
                    IconName::ImageOff
                } else {
                    IconName::Disc3
                })
                .size(px(icon_size)),
            )
            .into_any_element()
    }
}
/// Bordered subtle cover placeholder matching [`CoverArt`], for a slot with no track
/// (for example a batch edit whose tracks have different covers).
pub fn cover_placeholder(
    side: f32,
    icon: IconName,
    label: Option<String>,
    theme: MonoTheme,
) -> gpui_kit::AnyElement {
    let icon_size = (side * 0.3).round().clamp(14.0, 28.0);
    div()
        .size(px(side))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .rounded(metrics::RADIUS_MD)
        .bg(theme.bg_subtle)
        .border_1()
        .border_color(theme.border)
        .text_color(theme.fg_3)
        .child(Icon::new(icon).size(px(icon_size)))
        .when_some(label, |this, text| {
            this.child(
                div()
                    .px_1()
                    .max_w_full()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .child(text.clone().test_text(text)),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::base::test_support::sized_image_source;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, ImageSource, Render, Role, TestAppContext, Window, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;

    struct FluidCoverHarness(MonoTheme);

    impl Render for FluidCoverHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().children([
                CoverArt::new(10, None, CoverSize::custom_px(280.0), self.0),
                CoverArt::new(11, None, CoverSize::custom_px(48.0), self.0),
            ])
        }
    }

    #[gpui_kit::test]
    fn cover_size_custom_quantizes_clamps_and_renders_exact_square_bounds(cx: &mut TestAppContext) {
        assert_eq!(CoverSize::custom_px(10.0), CoverSize::Custom(16));
        assert_eq!(CoverSize::custom_px(277.3), CoverSize::Custom(278));
        assert_eq!(CoverSize::custom_px(396.0).side_px(), px(396.));

        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(400.), px(400.))), |_, cx| {
                cx.new(|_| FluidCoverHarness(theme))
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("cover-10-280").bounds().size,
                size(px(280.), px(280.)),
                "a 280px custom cover renders an exact square"
            );
            assert_eq!(
                window.find("cover-11-48").bounds().size,
                size(px(48.), px(48.)),
                "a 48px custom cover renders an exact square"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn cover_art_preview_enablement_is_independent_of_image(cx: &mut TestAppContext) {
        struct CoverHarness(Rc<Cell<u32>>);

        impl Render for CoverHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let ImageSource::Custom(load) = sized_image_source(44, 44)(&"fixture".into())
                else {
                    unreachable!("the test source loads synchronously");
                };
                let image = load(window, cx).unwrap().unwrap();
                let theme =
                    MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
                div()
                    .flex()
                    .children([(1, None, true), (2, Some(image), false)].map(
                        |(track_id, image, enabled)| {
                            let clicks = Rc::clone(&self.0);
                            CoverArt::new(track_id, image, CoverSize::Md, theme)
                                .label("Track artwork")
                                .on_preview("Preview", enabled, move |_, _| {
                                    clicks.set(clicks.get() + 1)
                                })
                        },
                    ))
                    .child(CoverArt::new(3, None, CoverSize::Md, theme).label("Track artwork"))
            }
        }

        let clicks = Rc::new(Cell::new(0));
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = crate::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| CoverHarness(Rc::clone(&clicks)))
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let preview = window.find("cover-1-44");
            assert_eq!(preview.role(), Some(Role::Button));
            assert_eq!(preview.label(), Some("Preview"));
            assert_ne!(preview.disabled(), Some(true));
            window.click("cover-1-44", cx);
            assert_eq!(clicks.get(), 1);

            let disabled = window.find("cover-2-44");
            assert_eq!(disabled.role(), Some(Role::Button));
            assert_eq!(disabled.label(), Some("Preview"));
            assert_eq!(disabled.disabled(), Some(true));
            window.click("cover-2-44", cx);
            assert_eq!(clicks.get(), 1);

            let placeholder = window.find("cover-3-44");
            assert_ne!(placeholder.role(), Some(Role::Button));
            assert_eq!(placeholder.label(), Some("Track artwork"));
        })
        .unwrap();
    }
}
