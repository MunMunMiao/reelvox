//! Canonical height and typography scale shared across every `rv-ui-kit` control.
//!
//! Replaces the split `MonoButtonSize` (`Xs/Sm/Md`) and `MonoInputSize` (`Sm/Md/Lg`)
//! enums with a single `24 / 28 / 32px` ladder whose [`ControlSize::Default`] is
//! `28px` (`1.75rem`) — matching the Sketch design specification across every
//! form input, select, segmented tab strip, and button.

use gpui_kit::{Pixels, Rems};

use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::theme::metrics;

/// Canonical interactive control height (`Compact = 24px`, `Default = 28px`, `Large = 32px`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlSize {
    /// `24px` (`1.5rem`) dense toolbars, dock pane strips, table filter bars, status bar triggers.
    Compact,
    /// `28px` (`1.75rem`) canonical Sketch control height for all buttons, inputs, selects,
    /// dropdowns, Settings fields, modals, and form rows.
    #[default]
    Default,
    /// `32px` (`2.0rem`) primary hero CTAs and large viewer controls.
    Large,
}

impl ControlSize {
    /// Canonical control frame height in `Rems` (`24 / 28 / 32px` at `16px` rem).
    pub const fn height(self) -> Rems {
        match self {
            Self::Compact => metrics::CONTROL_H_SM,
            Self::Default => metrics::CONTROL_H_MD,
            Self::Large => metrics::CONTROL_H_LG,
        }
    }

    /// Horizontal label padding and label type size for a text button of this height.
    pub(crate) const fn label_metrics(self) -> (Rems, Rems) {
        match self {
            Self::Compact => (metrics::SPACE_8, metrics::FONT_SIZE_XS),
            Self::Default => (metrics::SPACE_10, metrics::FONT_SIZE_SM),
            Self::Large => (metrics::SPACE_12, metrics::FONT_SIZE_MD),
        }
    }

    /// Height and label type size of a [`super::MonoSegmentedTabs`] bar of this size.
    pub(crate) const fn segmented_metrics(self) -> (Rems, Rems) {
        let font = match self {
            Self::Compact => metrics::FONT_SIZE_XS,
            Self::Default | Self::Large => metrics::FONT_SIZE_SM,
        };
        (self.height(), font)
    }

    /// Corner radius token paired with this control height.
    pub(crate) const fn radius(self) -> Pixels {
        match self {
            Self::Compact => metrics::RADIUS_SM,
            Self::Default | Self::Large => metrics::RADIUS_CONTROL,
        }
    }

    /// Vector icon dimension (`12 / 14 / 16px`) paired with this control height.
    pub(crate) const fn icon_rems(self) -> Rems {
        match self {
            Self::Compact => metrics::ICON_SIZE_XS,
            Self::Default => metrics::ICON_SIZE_SM,
            Self::Large => metrics::ICON_SIZE_MD,
        }
    }

    /// Builds a `1:1` vector icon sized for this control height.
    pub(crate) fn icon(self, icon: IconName) -> Icon {
        Icon::new(icon).with_size(self.icon_rems())
    }

    /// Height, font size, line height, horizontal padding, and radius for [`super::MonoInput`].
    pub(crate) const fn input_metrics(self) -> (Rems, Rems, Rems, Rems, Pixels) {
        match self {
            Self::Compact => (
                metrics::CONTROL_H_SM,
                metrics::FONT_SIZE_SM,
                metrics::LINE_HEIGHT_SM,
                metrics::SPACE_8,
                metrics::RADIUS_SM,
            ),
            Self::Default => (
                metrics::CONTROL_H_MD,
                metrics::FONT_SIZE_SM,
                metrics::LINE_HEIGHT_SM,
                metrics::SPACE_10,
                metrics::RADIUS_CONTROL,
            ),
            Self::Large => (
                metrics::CONTROL_H_LG,
                metrics::FONT_SIZE_MD,
                metrics::LINE_HEIGHT_MD,
                metrics::SPACE_10,
                metrics::RADIUS_CONTROL,
            ),
        }
    }

    /// Height, font size, horizontal padding, and radius for [`super::MonoSelect`].
    pub(crate) const fn select_metrics(self) -> (Rems, Rems, Rems, Pixels) {
        match self {
            Self::Compact => (
                metrics::CONTROL_H_SM,
                metrics::FONT_SIZE_SM,
                metrics::SPACE_8,
                metrics::RADIUS_SM,
            ),
            Self::Default => (
                metrics::CONTROL_H_MD,
                metrics::FONT_SIZE_SM,
                metrics::SPACE_10,
                metrics::RADIUS_SM,
            ),
            Self::Large => (
                metrics::CONTROL_H_LG,
                metrics::FONT_SIZE_MD,
                metrics::SPACE_10,
                metrics::RADIUS_MD,
            ),
        }
    }

    /// Height, font size, horizontal padding, and radius for [`super::MonoNumberInput`].
    pub(crate) const fn number_input_metrics(self) -> (Rems, Rems, Rems, Pixels) {
        match self {
            Self::Compact => (
                metrics::CONTROL_H_SM,
                metrics::FONT_SIZE_SM,
                metrics::SPACE_6,
                metrics::RADIUS_SM,
            ),
            Self::Default => (
                metrics::CONTROL_H_MD,
                metrics::FONT_SIZE_SM,
                metrics::SPACE_8,
                metrics::RADIUS_CONTROL,
            ),
            Self::Large => (
                metrics::CONTROL_H_LG,
                metrics::FONT_SIZE_MD,
                metrics::SPACE_10,
                metrics::RADIUS_CONTROL,
            ),
        }
    }
}
