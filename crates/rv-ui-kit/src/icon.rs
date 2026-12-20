//! Pure GPUI `svg()` vector icon primitive and `1:1` rem-scaled icon sizing.
//!
//! Replaces `gpui-component`'s `Icon` so `rv-ui-kit` and downstream crates render bundled
//! Reelvox overrides and Lucide vector icons directly through [`gpui_kit::svg`] without
//! pulling in `gpui-component`.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, DefiniteLength, Entity, Global, Hsla, IntoElement, Length,
    Pixels, Radians, Rems, Render, RenderOnce, SharedString, StyleRefinement, Styled, Svg,
    Transformation, Window, svg,
};

use crate::theme::{ShellTheme, metrics};

pub use gpui_kit::assets::{IconName, IconNamed};

/// Canonical `1:1` square icon size steps on the `Rems` scale (`12 / 14 / 16 / 20 / 24px` at `16px` rem).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IconSize {
    /// `12×12px` (`0.75rem`).
    XSmall,
    /// `14×14px` (`0.875rem`).
    Small,
    /// `16×16px` (`1.0rem`, default).
    Medium,
    /// `20×20px` (`1.25rem`).
    Large,
    /// `24×24px` (`1.5rem`).
    XLarge,
    /// Explicit `1:1` square length (`Rems` or `Pixels`).
    Custom(DefiniteLength),
}

impl IconSize {
    /// Resolves this size step into a `DefiniteLength`.
    pub const fn to_definite_length(self) -> DefiniteLength {
        match self {
            Self::XSmall => {
                DefiniteLength::Absolute(gpui_kit::AbsoluteLength::Rems(metrics::ICON_SIZE_XS))
            }
            Self::Small => {
                DefiniteLength::Absolute(gpui_kit::AbsoluteLength::Rems(metrics::ICON_SIZE_SM))
            }
            Self::Medium => {
                DefiniteLength::Absolute(gpui_kit::AbsoluteLength::Rems(metrics::ICON_SIZE_MD))
            }
            Self::Large => {
                DefiniteLength::Absolute(gpui_kit::AbsoluteLength::Rems(metrics::ICON_SIZE_LG))
            }
            Self::XLarge => {
                DefiniteLength::Absolute(gpui_kit::AbsoluteLength::Rems(metrics::ICON_SIZE_XL))
            }
            Self::Custom(len) => len,
        }
    }
}

impl From<Rems> for IconSize {
    fn from(value: Rems) -> Self {
        Self::Custom(value.into())
    }
}

impl From<Pixels> for IconSize {
    fn from(value: Pixels) -> Self {
        Self::Custom(value.into())
    }
}

impl From<DefiniteLength> for IconSize {
    fn from(value: DefiniteLength) -> Self {
        Self::Custom(value)
    }
}

/// Extension aliases and entity constructor on [`IconName`] for UI v2 vocabulary parity.
pub trait IconNameExt {
    /// Stop transport square glyph (`IconName::Square`).
    const STOP: IconName = IconName::Square;
    /// Horizontal parameter sliders glyph (`IconName::SlidersHorizontal`).
    const SLIDERS: IconName = IconName::SlidersHorizontal;
    /// Horizontal overflow actions glyph (`IconName::Ellipsis`).
    const MORE_HORIZONTAL: IconName = IconName::Ellipsis;
    /// Vertical overflow actions glyph (`IconName::EllipsisVertical`).
    const MORE_VERTICAL: IconName = IconName::EllipsisVertical;

    /// Wraps this icon name in an [`Entity<Icon>`] view.
    fn view(self, cx: &mut App) -> Entity<Icon>;
}

impl IconNameExt for IconName {
    fn view(self, cx: &mut App) -> Entity<Icon> {
        Icon::new(self).view(cx)
    }
}

struct IconResolver(Rc<dyn Fn(&str, &App) -> Option<SharedString>>);

impl Global for IconResolver {}

/// Installs an optional runtime SVG asset-path resolver for [`Icon`] instances.
pub fn set_icon_resolver(
    cx: &mut App,
    resolver: impl Fn(&str, &App) -> Option<SharedString> + 'static,
) {
    cx.set_global(IconResolver(Rc::new(resolver)));
}

/// Resolves `path` against any installed icon resolver, falling back to `path`.
pub fn resolve_icon_path(path: SharedString, cx: &App) -> SharedString {
    match cx.try_global::<IconResolver>() {
        Some(resolver) if !path.is_empty() => (resolver.0)(&path, cx).unwrap_or(path),
        _ => path,
    }
}

#[derive(Clone)]
enum IconSource {
    Path(SharedString),
    Data(Arc<[u8]>),
}

/// Pure GPUI `svg()` vector icon element enforcing a `1:1` square box and `.flex_shrink_0()`.
#[derive(Clone, IntoElement)]
pub struct Icon {
    style: StyleRefinement,
    source: IconSource,
    text_color: Option<Hsla>,
    size: Option<IconSize>,
    transformation: Option<Transformation>,
}

impl_debug_non_exhaustive!(Icon);

impl Default for Icon {
    fn default() -> Self {
        Self {
            style: StyleRefinement::default(),
            source: IconSource::Path(SharedString::default()),
            text_color: None,
            size: None,
            transformation: None,
        }
    }
}

impl<T: IconNamed> From<T> for Icon {
    fn from(value: T) -> Self {
        Self::default().path(value.path())
    }
}

impl Icon {
    /// Creates a `1:1` vector icon from an [`IconName`] or custom [`IconNamed`] type.
    pub fn new(icon: impl Into<Self>) -> Self {
        icon.into()
    }

    /// Empty placeholder icon that still reserves its `1:1` layout slot.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Stop square transport glyph (`IconName::Square`).
    pub fn stop() -> Self {
        Self::new(IconName::STOP)
    }

    /// Parameter sliders glyph (`IconName::SlidersHorizontal`).
    pub fn sliders() -> Self {
        Self::new(IconName::SLIDERS)
    }

    /// Horizontal overflow glyph (`IconName::Ellipsis`).
    pub fn more_horizontal() -> Self {
        Self::new(IconName::MORE_HORIZONTAL)
    }

    /// Vertical overflow glyph (`IconName::EllipsisVertical`).
    pub fn more_vertical() -> Self {
        Self::new(IconName::MORE_VERTICAL)
    }

    /// Sets the asset bundle path (e.g. `"icons/search.svg"`), replacing any previous source.
    pub fn path(mut self, path: impl Into<SharedString>) -> Self {
        self.source = IconSource::Path(path.into());
        self
    }

    /// Sets raw inline SVG bytes without requiring an asset-bundle path.
    pub fn data(mut self, data: &[u8]) -> Self {
        self.source = IconSource::Data(Arc::from(data));
        self
    }

    /// Sets a canonical [`IconSize`] or custom `1:1` length.
    pub fn with_size(mut self, size: impl Into<IconSize>) -> Self {
        self.size = Some(size.into());
        self
    }

    /// `12×12px` (`ICON_SIZE_XS`, `0.75rem`).
    pub fn xsmall(self) -> Self {
        self.with_size(IconSize::XSmall)
    }

    /// `14×14px` (`ICON_SIZE_SM`, `0.875rem`).
    pub fn small(self) -> Self {
        self.with_size(IconSize::Small)
    }

    /// `16×16px` (`ICON_SIZE_MD`, `1.0rem`).
    pub fn medium(self) -> Self {
        self.with_size(IconSize::Medium)
    }

    /// `20×20px` (`ICON_SIZE_LG`, `1.25rem`).
    pub fn large(self) -> Self {
        self.with_size(IconSize::Large)
    }

    /// `24×24px` (`ICON_SIZE_XL`, `1.5rem`).
    pub fn xlarge(self) -> Self {
        self.with_size(IconSize::XLarge)
    }

    /// Applies an arbitrary SVG transformation, replacing any previous transform/rotation.
    pub fn transform(mut self, transformation: Transformation) -> Self {
        self.transformation = Some(transformation);
        self
    }

    /// Rotates the vector icon around its center by `radians`.
    pub fn rotate(mut self, radians: impl Into<Radians>) -> Self {
        self.transformation = Some(Transformation::rotate(radians));
        self
    }

    /// Wraps this icon in an [`Entity<Icon>`].
    pub fn view(self, cx: &mut App) -> Entity<Self> {
        cx.new(|_| self)
    }

    fn resolved(mut self, cx: &App) -> Self {
        if let IconSource::Path(path) = self.source {
            self.source = IconSource::Path(resolve_icon_path(path, cx));
        }
        self
    }

    fn into_svg(mut self, fallback_color: Hsla) -> Svg {
        let color = self
            .text_color
            .or(self.style.text.color)
            .unwrap_or(fallback_color);

        // Enforce a strictly 1:1 square bounding box even if a caller only set `.w(...)` or `.h(...)`.
        let styled_square: Option<Length> = match (self.style.size.width, self.style.size.height) {
            (Some(w), _) => Some(w),
            (None, Some(h)) => Some(h),
            (None, None) => None,
        };
        if let Some(side) = styled_square {
            self.style.size.width = Some(side);
            self.style.size.height = Some(side);
        }

        let explicit_size = self.size.map(IconSize::to_definite_length).or_else(|| {
            if styled_square.is_none() {
                Some(IconSize::Medium.to_definite_length())
            } else {
                None
            }
        });

        svg()
            .map(|mut el| {
                *el.style() = self.style;
                el
            })
            .flex_shrink_0()
            .text_color(color)
            .when_some(explicit_size, |el, side| el.size(side))
            .map(|el| match self.source {
                IconSource::Path(path) => el.path(path),
                IconSource::Data(bytes) => el.data(&bytes),
            })
            .when_some(self.transformation, |el, transform| {
                el.with_transformation(transform)
            })
    }
}

impl Styled for Icon {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }

    fn text_color(mut self, color: impl Into<Hsla>) -> Self {
        self.text_color = Some(color.into());
        self
    }
}

impl RenderOnce for Icon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.resolved(cx).into_svg(window.text_style().color)
    }
}

impl Render for Icon {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = ShellTheme::global(cx).fg;
        self.clone().resolved(cx).into_svg(fg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::ReelvoxAssets;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AssetSource as _, InteractiveElement as _, ParentElement as _, TestAppContext, div, px,
        size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

    #[test]
    fn all_ui_v2_required_icons_resolve_in_reelvox_assets() {
        let required = [
            IconName::ArrowLeft,
            IconName::ArrowUp,
            IconName::Square,
            IconName::STOP,
            IconName::Hand,
            IconName::Ban,
            IconName::Check,
            IconName::Minus,
            IconName::Plus,
            IconName::ChevronRight,
            IconName::ChevronDown,
            IconName::Folder,
            IconName::FolderSync,
            IconName::SLIDERS,
            IconName::Activity,
            IconName::ShieldCheck,
            IconName::Globe,
            IconName::Sparkles,
            IconName::MORE_HORIZONTAL,
            IconName::ExternalLink,
            IconName::X,
            IconName::Search,
            IconName::Volume2,
            IconName::VolumeX,
            IconName::Lock,
            IconName::LoaderCircle,
        ];
        for icon in required {
            let path = icon.path();
            let loaded = ReelvoxAssets.load(&path).expect("load icon");
            assert!(loaded.is_some(), "missing bundled SVG for {path}");
        }
    }

    #[gpui_kit::test]
    fn icons_enforce_one_to_one_square_rem_bounds_across_zoom_steps(cx: &mut TestAppContext) {
        use gpui_kit::base::TestSupportExt as _;

        struct IconHarness;
        impl Render for IconHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("icon-harness")
                    .size_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("ic-xs")
                            .test_support()
                            .flex()
                            .child(Icon::new(IconName::Check).xsmall()),
                    )
                    .child(
                        div()
                            .id("ic-sm")
                            .test_support()
                            .flex()
                            .child(Icon::new(IconName::Folder).small()),
                    )
                    .child(
                        div()
                            .id("ic-md")
                            .test_support()
                            .flex()
                            .child(Icon::new(IconName::Search)),
                    )
                    .child(
                        div()
                            .id("ic-lg")
                            .test_support()
                            .flex()
                            .child(Icon::new(IconName::Sparkles).large()),
                    )
                    .child(
                        div()
                            .id("ic-xl")
                            .test_support()
                            .flex()
                            .child(Icon::new(IconName::Globe).xlarge()),
                    )
                    .child(
                        div()
                            .id("ic-w-only")
                            .test_support()
                            .flex()
                            .child(Icon::new(IconName::Lock).w(metrics::ICON_SIZE_SM)),
                    )
            }
        }

        cx.update(crate::theme::init);
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(360.), px(120.))), |_, cx| {
                cx.new(|_| IconHarness)
            });

        for step in [UiFontSize::Compact, UiFontSize::Default, UiFontSize::Large] {
            cx.update(|cx| {
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Light,
                    Locale::EnUs,
                    false,
                    step,
                    cx,
                );
            });
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let scale = step.scale();
                for (id, base_px) in [
                    ("ic-xs", 12.0),
                    ("ic-sm", 14.0),
                    ("ic-md", 16.0),
                    ("ic-lg", 20.0),
                    ("ic-xl", 24.0),
                    ("ic-w-only", 14.0),
                ] {
                    let bounds = window.find(id).bounds();
                    let expected = px(base_px * scale);
                    assert!(
                        (bounds.size.width - expected).abs() < px(0.5),
                        "{step:?} {id} width {:?} != {expected:?}",
                        bounds.size.width
                    );
                    assert_eq!(
                        bounds.size.width, bounds.size.height,
                        "{step:?} {id} must be strictly 1:1 square"
                    );
                }
            })
            .expect("verify icon bounds");
        }
    }
}
