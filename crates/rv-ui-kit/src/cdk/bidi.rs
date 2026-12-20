//! Headless bidirectional layout (`LTR` / `RTL`) primitives bridging [`gpui_kit::base::LayoutDirection`].

use gpui_kit::App;
use gpui_kit::base::{Align, LayoutDirection, Placement};
use rv_core::Locale;
use rv_i18n::is_rtl_locale;

/// Horizontal reading and layout direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Direction {
    #[default]
    Ltr,
    Rtl,
}

impl Direction {
    /// Returns `true` when the layout direction is left-to-right.
    pub const fn is_ltr(self) -> bool {
        matches!(self, Self::Ltr)
    }

    /// Returns `true` when the layout direction is right-to-left.
    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::Rtl)
    }

    /// Returns the opposite reading direction (`Ltr` <-> `Rtl`).
    pub const fn opposite(self) -> Self {
        match self {
            Self::Ltr => Self::Rtl,
            Self::Rtl => Self::Ltr,
        }
    }

    /// Converts from [`gpui_kit::base::LayoutDirection`].
    pub const fn from_gpui(direction: LayoutDirection) -> Self {
        match direction {
            LayoutDirection::Ltr => Self::Ltr,
            LayoutDirection::Rtl => Self::Rtl,
        }
    }

    /// Converts to [`gpui_kit::base::LayoutDirection`].
    pub const fn to_gpui(self) -> LayoutDirection {
        match self {
            Self::Ltr => LayoutDirection::Ltr,
            Self::Rtl => LayoutDirection::Rtl,
        }
    }

    /// Derives direction from a BCP-47 locale tag (such as `"ar-EG"` or `"en-US"`).
    pub fn from_locale(locale: &str) -> Self {
        Self::from_gpui(LayoutDirection::from_locale(locale))
    }

    /// Derives direction from an [`rv_core::Locale`].
    pub const fn from_rv_locale(locale: Locale) -> Self {
        if is_rtl_locale(locale) {
            Self::Rtl
        } else {
            Self::Ltr
        }
    }

    /// Reads the active global GPUI layout direction.
    pub fn global(cx: &App) -> Self {
        Self::from_gpui(LayoutDirection::global(cx))
    }

    /// Applies this direction to GPUI's global [`LayoutDirection`] and refreshes windows.
    pub fn set_global(self, cx: &mut App) {
        self.to_gpui().set_global(cx);
    }

    /// Mirrors horizontal [`Placement`] (`Left` <-> `Right`) in RTL while leaving `Top`/`Bottom` intact.
    pub const fn flip_placement(self, placement: Placement) -> Placement {
        match (self, placement) {
            (Self::Rtl, Placement::Left) => Placement::Right,
            (Self::Rtl, Placement::Right) => Placement::Left,
            (_, other) => other,
        }
    }

    /// Mirrors logical [`Align`] (`Start` <-> `End`) in RTL while leaving `Center` intact.
    pub const fn flip_align(self, align: Align) -> Align {
        match (self, align) {
            (Self::Rtl, Align::Start) => Align::End,
            (Self::Rtl, Align::End) => Align::Start,
            (_, other) => other,
        }
    }

    /// Maps a horizontal arrow key (`"left"` / `"right"`) to a logical index step (`-1` / `+1`).
    ///
    /// In RTL layouts, pressing `"left"` moves visually left toward the next logical item (`+1`),
    /// and pressing `"right"` moves toward the previous logical item (`-1`).
    pub fn horizontal_step(self, key: &str) -> Option<isize> {
        match key {
            "left" => Some(if self.is_rtl() { 1 } else { -1 }),
            "right" => Some(if self.is_rtl() { -1 } else { 1 }),
            _ => None,
        }
    }
}

impl From<LayoutDirection> for Direction {
    fn from(value: LayoutDirection) -> Self {
        Self::from_gpui(value)
    }
}

impl From<Direction> for LayoutDirection {
    fn from(value: Direction) -> Self {
        value.to_gpui()
    }
}

/// Directionality snapshot and helper bridging [`gpui_kit::base::LayoutDirection`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Directionality {
    value: Direction,
}

impl Directionality {
    /// Creates a [`Directionality`] for an explicit [`Direction`].
    pub const fn new(value: Direction) -> Self {
        Self { value }
    }

    /// Creates an explicit left-to-right [`Directionality`].
    pub const fn ltr() -> Self {
        Self {
            value: Direction::Ltr,
        }
    }

    /// Creates an explicit right-to-left [`Directionality`].
    pub const fn rtl() -> Self {
        Self {
            value: Direction::Rtl,
        }
    }

    /// Bridges directly from [`gpui_kit::base::LayoutDirection`].
    pub const fn from_gpui(direction: LayoutDirection) -> Self {
        Self::new(Direction::from_gpui(direction))
    }

    /// Reads GPUI's active global [`LayoutDirection`].
    pub fn from_app(cx: &App) -> Self {
        Self::new(Direction::global(cx))
    }

    /// Derives [`Directionality`] from a BCP-47 locale tag.
    pub fn from_locale(locale: &str) -> Self {
        Self::new(Direction::from_locale(locale))
    }

    /// Derives [`Directionality`] from an [`rv_core::Locale`].
    pub const fn from_rv_locale(locale: Locale) -> Self {
        Self::new(Direction::from_rv_locale(locale))
    }

    /// Returns the underlying [`Direction`].
    pub const fn value(&self) -> Direction {
        self.value
    }

    /// Alias for [`Self::value`].
    pub const fn direction(&self) -> Direction {
        self.value
    }

    /// Returns `true` when reading direction is right-to-left.
    pub const fn is_rtl(&self) -> bool {
        self.value.is_rtl()
    }

    /// Returns `true` when reading direction is left-to-right.
    pub const fn is_ltr(&self) -> bool {
        self.value.is_ltr()
    }

    /// Converts to [`gpui_kit::base::LayoutDirection`].
    pub const fn to_gpui(&self) -> LayoutDirection {
        self.value.to_gpui()
    }

    /// Updates the stored direction value.
    pub fn set_direction(&mut self, value: Direction) {
        self.value = value;
    }

    /// Writes this directionality into GPUI's global [`LayoutDirection`].
    pub fn apply_to_app(&self, cx: &mut App) {
        self.value.set_global(cx);
    }

    /// Mirrors horizontal [`Placement`] (`Left` <-> `Right`) in RTL.
    pub const fn mirror_placement(&self, placement: Placement) -> Placement {
        self.value.flip_placement(placement)
    }

    /// Mirrors logical [`Align`] (`Start` <-> `End`) in RTL.
    pub const fn mirror_align(&self, align: Align) -> Align {
        self.value.flip_align(align)
    }

    /// Physical placement corresponding to inline-start (`Left` in LTR, `Right` in RTL).
    pub const fn inline_start_placement(&self) -> Placement {
        if self.is_rtl() {
            Placement::Right
        } else {
            Placement::Left
        }
    }

    /// Physical placement corresponding to inline-end (`Right` in LTR, `Left` in RTL).
    pub const fn inline_end_placement(&self) -> Placement {
        if self.is_rtl() {
            Placement::Left
        } else {
            Placement::Right
        }
    }

    /// Maps a horizontal arrow key (`"left"` / `"right"`) to a logical step (`-1` / `+1`).
    pub fn horizontal_step(&self, key: &str) -> Option<isize> {
        self.value.horizontal_step(key)
    }

    /// Returns `true` when `key` advances logically forward (`"right"` in LTR, `"left"` in RTL).
    pub fn is_horizontal_forward(&self, key: &str) -> bool {
        self.horizontal_step(key) == Some(1)
    }

    /// Returns `true` when `key` moves logically backward (`"left"` in LTR, `"right"` in RTL).
    pub fn is_horizontal_backward(&self, key: &str) -> bool {
        self.horizontal_step(key) == Some(-1)
    }

    /// Unit sign along the inline axis (`1.0` in LTR, `-1.0` in RTL).
    pub const fn horizontal_sign(&self) -> f32 {
        if self.is_rtl() { -1.0 } else { 1.0 }
    }
}

impl From<Direction> for Directionality {
    fn from(value: Direction) -> Self {
        Self::new(value)
    }
}

impl From<LayoutDirection> for Directionality {
    fn from(value: LayoutDirection) -> Self {
        Self::from_gpui(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[test]
    fn direction_conversions_placement_and_horizontal_arrows() {
        assert!(Direction::Ltr.is_ltr());
        assert!(!Direction::Ltr.is_rtl());
        assert!(Direction::Rtl.is_rtl());
        assert_eq!(Direction::Ltr.opposite(), Direction::Rtl);
        assert_eq!(Direction::Rtl.opposite(), Direction::Ltr);

        assert_eq!(Direction::from_gpui(LayoutDirection::Ltr), Direction::Ltr);
        assert_eq!(Direction::from_gpui(LayoutDirection::Rtl), Direction::Rtl);
        assert_eq!(Direction::Rtl.to_gpui(), LayoutDirection::Rtl);

        assert_eq!(Direction::from_locale("ar-SA"), Direction::Rtl);
        assert_eq!(Direction::from_locale("he"), Direction::Rtl);
        assert_eq!(Direction::from_locale("en-US"), Direction::Ltr);
        assert_eq!(Direction::from_rv_locale(Locale::Ar), Direction::Rtl);
        assert_eq!(Direction::from_rv_locale(Locale::EnUs), Direction::Ltr);

        let ltr = Directionality::ltr();
        assert_eq!(ltr.mirror_placement(Placement::Left), Placement::Left);
        assert_eq!(ltr.mirror_placement(Placement::Right), Placement::Right);
        assert_eq!(ltr.mirror_placement(Placement::Top), Placement::Top);
        assert_eq!(ltr.mirror_align(Align::Start), Align::Start);
        assert_eq!(ltr.inline_start_placement(), Placement::Left);
        assert_eq!(ltr.inline_end_placement(), Placement::Right);
        assert_eq!(ltr.horizontal_step("left"), Some(-1));
        assert_eq!(ltr.horizontal_step("right"), Some(1));
        assert_eq!(ltr.horizontal_step("up"), None);
        assert!(ltr.is_horizontal_backward("left"));
        assert!(ltr.is_horizontal_forward("right"));
        assert_eq!(ltr.horizontal_sign(), 1.0);

        let rtl = Directionality::rtl();
        assert_eq!(rtl.mirror_placement(Placement::Left), Placement::Right);
        assert_eq!(rtl.mirror_placement(Placement::Right), Placement::Left);
        assert_eq!(rtl.mirror_placement(Placement::Bottom), Placement::Bottom);
        assert_eq!(rtl.mirror_align(Align::Start), Align::End);
        assert_eq!(rtl.mirror_align(Align::End), Align::Start);
        assert_eq!(rtl.mirror_align(Align::Center), Align::Center);
        assert_eq!(rtl.inline_start_placement(), Placement::Right);
        assert_eq!(rtl.inline_end_placement(), Placement::Left);
        assert_eq!(rtl.horizontal_step("left"), Some(1));
        assert_eq!(rtl.horizontal_step("right"), Some(-1));
        assert!(rtl.is_horizontal_forward("left"));
        assert!(rtl.is_horizontal_backward("right"));
        assert_eq!(rtl.horizontal_sign(), -1.0);
    }

    #[gpui_kit::test]
    fn directionality_bridges_gpui_global_layout_direction(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            assert_eq!(Direction::global(cx), Direction::Ltr);
            assert!(!Directionality::from_app(cx).is_rtl());

            Directionality::rtl().apply_to_app(cx);
            assert_eq!(LayoutDirection::global(cx), LayoutDirection::Rtl);
            assert!(Directionality::from_app(cx).is_rtl());
            assert_eq!(
                Directionality::from_app(cx).horizontal_step("left"),
                Some(1)
            );

            Direction::Ltr.set_global(cx);
            assert_eq!(LayoutDirection::global(cx), LayoutDirection::Ltr);
            assert!(Directionality::from_app(cx).is_ltr());
        });
    }
}
