use gpui_kit::Hsla;
use gpui_kit::base::Button as BaseButton;
use gpui_kit::{InteractiveElement as _, StatefulInteractiveElement as _, Styled as _};

use super::MonoButtonVariant;
use rv_ui_kit::theme::{MonoTheme, metrics};

/// Headless button with a pointer cursor on hover and the default cursor when disabled.
pub(super) fn plain_base(id: gpui_kit::ElementId) -> BaseButton {
    BaseButton::new(id)
        .cursor_pointer()
        .styles(|styles| styles.disabled(|style| style.cursor_default()))
}

pub(super) fn is_solid_variant(variant: MonoButtonVariant) -> bool {
    matches!(
        variant,
        MonoButtonVariant::Primary | MonoButtonVariant::Danger | MonoButtonVariant::Accent
    )
}

/// Variants whose resting surface is transparent or translucent (`alpha < 1.0`).
///
/// GPUI's `BoxShadow` with `spread_radius > 0` paints a solid filled quad across the element's
/// entire interior behind it; opaque controls mask that interior fill with their background,
/// while transparent/translucent variants must use a hollow `FOCUS_VISIBLE_RING_PX` border so
/// the focus color never floods across the control's label.
pub(super) fn is_transparent_variant(variant: MonoButtonVariant) -> bool {
    matches!(
        variant,
        MonoButtonVariant::Ghost
            | MonoButtonVariant::DangerGhost
            | MonoButtonVariant::DangerSoft
            | MonoButtonVariant::Viewer
            | MonoButtonVariant::ViewerGhost
            | MonoButtonVariant::Plain
    )
}

/// Keyboard `Focus-Visible` ring matching the button's fill polarity:
/// - Solid filled buttons (`Primary`, `Danger`, `Accent`) paint a `1.5px` outer surface gap +
///   `1.5px` solid `theme.focus` outer ring (`focus_ring_solid_on_surface`).
/// - Opaque bordered/subtle buttons (`Secondary`, `Subtle`, `Field`) paint a clean `1.5px` solid
///   `theme.focus` outer ring (`focus_ring_on_surface`).
/// - Transparent and translucent buttons (`Ghost`, `DangerGhost`, `DangerSoft`, `Viewer`, `ViewerGhost`, `Plain`)
///   paint a hollow `1.5px` `theme.focus` border so no shadow quad bleeds through their interior.
pub(super) fn with_focus_ring(
    button: BaseButton,
    variant: MonoButtonVariant,
    theme: &MonoTheme,
) -> BaseButton {
    let transparent = gpui_kit::transparent_black();
    if is_transparent_variant(variant) {
        let focus_color = theme.focus;
        let button = if matches!(
            variant,
            MonoButtonVariant::DangerSoft | MonoButtonVariant::Viewer
        ) {
            button.border_1()
        } else {
            button.border(rv_ui_kit::elevation::FOCUS_VISIBLE_RING_PX)
        };
        return button
            .border_color(transparent)
            .focus_visible(move |style| style.border_color(focus_color));
    }
    let ring = if is_solid_variant(variant) {
        rv_ui_kit::elevation::focus_ring_solid_on_surface(theme)
    } else {
        rv_ui_kit::elevation::focus_ring_on_surface(theme)
    };
    button
        .border_1()
        .border_color(transparent)
        .focus_visible(move |style| style.border_color(transparent).shadow(ring))
}

/// Transparent focus-ringed foundation for disclosures, chips, and menu rows.
pub(super) fn subtle_base(id: gpui_kit::ElementId, theme: &MonoTheme) -> BaseButton {
    let hover = theme.surface_menu_hover;
    let hover_fg = theme.fg;
    let active = theme.surface_button_active;
    let selected = theme.bg_sel;
    let disabled_fg = theme.fg_3;
    let transparent = gpui_kit::transparent_black();
    let focus_color = theme.focus;
    BaseButton::new(id)
        .rounded(metrics::RADIUS_SM)
        .border(rv_ui_kit::elevation::FOCUS_VISIBLE_RING_PX)
        .border_color(transparent)
        .text_color(theme.fg_2)
        .cursor_pointer()
        .hover(move |style| style.bg(hover).text_color(hover_fg))
        .active(move |style| style.bg(active))
        .focus_visible(move |style| style.border_color(focus_color))
        .styles(move |styles| {
            styles
                .selected(move |s| s.bg(selected))
                .disabled(move |s| s.text_color(disabled_fg).cursor_default())
        })
}

pub(super) fn variant_press_colors(
    variant: MonoButtonVariant,
    theme: &MonoTheme,
) -> Option<(Hsla, Hsla)> {
    match variant {
        MonoButtonVariant::Field => Some((theme.surface_field, theme.surface_button_active)),
        MonoButtonVariant::Danger => Some((theme.err_fill, theme.err_fill_active)),
        MonoButtonVariant::Primary | MonoButtonVariant::Accent => {
            Some((theme.accent_fill, theme.accent_fill_active))
        }
        MonoButtonVariant::Secondary => Some((theme.surface_button, theme.surface_button_active)),
        MonoButtonVariant::Ghost => {
            Some((gpui_kit::transparent_black(), theme.surface_button_active))
        }
        MonoButtonVariant::Subtle => Some((theme.bg_subtle, theme.surface_button_active)),
        MonoButtonVariant::DangerSoft => Some((
            theme.err_bg,
            theme.err.opacity(if theme.is_dark { 0.22 } else { 0.16 }),
        )),
        MonoButtonVariant::DangerGhost => {
            Some((gpui_kit::transparent_black(), theme.err.opacity(0.22)))
        }
        MonoButtonVariant::Viewer => Some((
            theme.viewer_surface.opacity(0.80),
            theme.viewer_control_active.opacity(0.92),
        )),
        MonoButtonVariant::ViewerGhost => {
            Some((gpui_kit::transparent_black(), theme.viewer_fg.opacity(0.22)))
        }
        MonoButtonVariant::Plain => None,
    }
}

pub(super) fn paint_disabled_override<E: gpui_kit::Styled>(
    button: E,
    variant: MonoButtonVariant,
    theme: &MonoTheme,
) -> E {
    let transparent = gpui_kit::transparent_black();
    let disabled_fg = theme.fg_3.opacity(0.65);
    match variant {
        MonoButtonVariant::Field => button
            .bg(theme.surface_field.opacity(0.5))
            .border_color(theme.input_border.opacity(0.5))
            .text_color(disabled_fg)
            .opacity(0.75),
        MonoButtonVariant::Danger => button
            .bg(theme.err_fill.opacity(0.2))
            .text_color(disabled_fg)
            .opacity(0.75),
        MonoButtonVariant::Primary | MonoButtonVariant::Accent => button
            .bg(theme.send_disabled_bg)
            .text_color(theme.send_disabled_fg),
        MonoButtonVariant::Secondary => button
            .bg(theme.surface_button.opacity(0.5))
            .border_color(theme.border_strong.opacity(0.5))
            .text_color(disabled_fg)
            .opacity(0.75),
        MonoButtonVariant::Ghost => button.bg(transparent).text_color(disabled_fg).opacity(0.65),
        MonoButtonVariant::Subtle => button
            .bg(theme.bg_subtle.opacity(0.5))
            .text_color(disabled_fg)
            .opacity(0.65),
        MonoButtonVariant::DangerSoft => button
            .bg(theme.err_bg.opacity(0.5))
            .border_color(theme.err.opacity(0.28 * 0.3))
            .text_color(disabled_fg)
            .opacity(0.75),
        MonoButtonVariant::DangerGhost => {
            button.bg(transparent).text_color(disabled_fg).opacity(0.65)
        }
        MonoButtonVariant::Viewer => button
            .bg(theme.viewer_surface.opacity(0.45))
            .border_color(theme.viewer_fg.opacity(0.08))
            .text_color(theme.viewer_fg.opacity(0.45)),
        MonoButtonVariant::ViewerGhost => button
            .bg(transparent)
            .text_color(theme.viewer_fg.opacity(0.40)),
        MonoButtonVariant::Plain => button,
    }
}

pub(super) fn paint_base_variant(
    button: BaseButton,
    variant: MonoButtonVariant,
    theme: &MonoTheme,
    interactive: bool,
) -> BaseButton {
    let button = button.rounded(metrics::RADIUS_SM);
    let transparent = gpui_kit::transparent_black();
    let disabled_fg = theme.fg_3.opacity(0.65);
    match variant {
        MonoButtonVariant::Field => {
            let bg = theme.surface_field;
            let fg = theme.fg;
            let border = theme.input_border;
            let hover = theme.surface_menu_hover;
            let hover_border = theme.border_strong;
            let active = theme.surface_button_active;
            let ring = rv_ui_kit::elevation::focus_ring_shadows(theme, bg);
            let b = button
                .bg(bg)
                .text_color(fg)
                .border_1()
                .border_color(border)
                .focus_visible(move |s| s.border_color(transparent).shadow(ring))
                .styles(move |styles| {
                    styles.disabled(move |d| {
                        d.cursor_default()
                            .bg(bg.opacity(0.5))
                            .border_color(border.opacity(0.5))
                            .text_color(disabled_fg)
                            .opacity(0.75)
                    })
                });
            if interactive {
                b.hover(move |s| s.bg(hover).border_color(hover_border))
                    .active(move |s| s.bg(active))
            } else {
                b
            }
        }
        MonoButtonVariant::Danger => solid_fill(
            button,
            SolidFillPalette {
                fill: theme.err_fill,
                hover: theme.err_fill_hover,
                active: theme.err_fill_active,
                fg: theme.err_fill_fg,
                disabled_bg: theme.err_fill.opacity(0.2),
                disabled_fg,
            },
            interactive,
        ),
        MonoButtonVariant::Primary | MonoButtonVariant::Accent => {
            let hover = theme.accent_fill_hover;
            let active = theme.accent_fill_active;
            let disabled_bg = theme.send_disabled_bg;
            let disabled_fg = theme.send_disabled_fg;
            let b = button
                .bg(theme.accent_fill)
                .text_color(theme.accent_fill_fg)
                .styles(move |styles| {
                    styles.disabled(move |d| {
                        d.bg(disabled_bg).text_color(disabled_fg).cursor_default()
                    })
                });
            if interactive {
                b.hover(move |s| s.bg(hover)).active(move |s| s.bg(active))
            } else {
                b
            }
        }
        MonoButtonVariant::Secondary => {
            let bg = theme.surface_button;
            let hover = theme.surface_button_hover;
            let active = theme.surface_button_active;
            let border = theme.border_strong;
            let fg = theme.fg;
            let b = button
                .bg(bg)
                .text_color(fg)
                .border_1()
                .border_color(border)
                .styles(move |styles| {
                    styles.selected(move |s| s.bg(active)).disabled(move |d| {
                        d.cursor_default()
                            .bg(bg.opacity(0.5))
                            .border_color(border.opacity(0.5))
                            .text_color(disabled_fg)
                            .opacity(0.75)
                    })
                });
            if interactive {
                b.hover(move |s| s.bg(hover)).active(move |s| s.bg(active))
            } else {
                b
            }
        }
        MonoButtonVariant::Ghost => {
            let hover = theme.surface_menu_hover;
            let active = theme.surface_button_active;
            let fg = theme.fg_2;
            let hover_fg = theme.fg;
            let b = button.bg(transparent).text_color(fg).styles(move |styles| {
                styles.disabled(move |d| {
                    d.cursor_default()
                        .bg(transparent)
                        .text_color(disabled_fg)
                        .opacity(0.65)
                })
            });
            if interactive {
                b.hover(move |s| s.bg(hover).text_color(hover_fg))
                    .active(move |s| s.bg(active))
            } else {
                b
            }
        }
        MonoButtonVariant::Subtle => {
            let bg = theme.bg_subtle;
            let hover = theme.bg_hover;
            let active = theme.surface_button_active;
            let fg = theme.fg_2;
            let hover_fg = theme.fg;
            let b = button.bg(bg).text_color(fg).styles(move |styles| {
                styles.disabled(move |d| {
                    d.cursor_default()
                        .bg(bg.opacity(0.5))
                        .text_color(disabled_fg)
                        .opacity(0.65)
                })
            });
            if interactive {
                b.hover(move |s| s.bg(hover).text_color(hover_fg))
                    .active(move |s| s.bg(active))
            } else {
                b
            }
        }
        MonoButtonVariant::DangerSoft => {
            let bg = theme.err_bg;
            let fg = theme.err;
            let border = theme.err.opacity(0.28);
            let hover = theme.err.opacity(if theme.is_dark { 0.18 } else { 0.14 });
            let active = theme.err.opacity(if theme.is_dark { 0.22 } else { 0.16 });
            let b = button
                .bg(bg)
                .text_color(fg)
                .border_1()
                .border_color(border)
                .styles(move |styles| {
                    styles.disabled(move |d| {
                        d.cursor_default()
                            .bg(bg.opacity(0.5))
                            .border_color(border.opacity(0.3))
                            .text_color(disabled_fg)
                            .opacity(0.75)
                    })
                });
            if interactive {
                b.hover(move |s| s.bg(hover)).active(move |s| s.bg(active))
            } else {
                b
            }
        }
        MonoButtonVariant::DangerGhost => {
            let hover = theme.err_bg;
            let active = theme.err.opacity(0.22);
            let fg = theme.err;
            let b = button.bg(transparent).text_color(fg).styles(move |styles| {
                styles.disabled(move |d| {
                    d.cursor_default()
                        .bg(transparent)
                        .text_color(disabled_fg)
                        .opacity(0.65)
                })
            });
            if interactive {
                b.hover(move |s| s.bg(hover)).active(move |s| s.bg(active))
            } else {
                b
            }
        }
        MonoButtonVariant::Viewer => {
            let bg = theme.viewer_surface.opacity(0.80);
            let hover = theme.viewer_control_hover.opacity(0.86);
            let active = theme.viewer_control_active.opacity(0.92);
            let fg = theme.viewer_fg;
            let border = theme.viewer_fg.opacity(0.16);
            let b = button
                .bg(bg)
                .text_color(fg)
                .border_1()
                .border_color(border)
                .styles(move |styles| {
                    styles.disabled(move |d| {
                        d.cursor_default()
                            .bg(theme.viewer_surface.opacity(0.45))
                            .border_color(theme.viewer_fg.opacity(0.08))
                            .text_color(fg.opacity(0.45))
                    })
                });
            if interactive {
                b.hover(move |s| s.bg(hover)).active(move |s| s.bg(active))
            } else {
                b
            }
        }
        MonoButtonVariant::ViewerGhost => {
            let fg = theme.viewer_fg.opacity(0.86);
            let hover_fg = theme.viewer_fg;
            let hover = theme.viewer_fg.opacity(0.15);
            let active = theme.viewer_fg.opacity(0.22);
            let b = button.bg(transparent).text_color(fg).styles(move |styles| {
                styles.disabled(move |d| {
                    d.cursor_default()
                        .bg(transparent)
                        .text_color(fg.opacity(0.45))
                })
            });
            if interactive {
                b.hover(move |s| s.bg(hover).text_color(hover_fg))
                    .active(move |s| s.bg(active))
            } else {
                b
            }
        }
        MonoButtonVariant::Plain => button,
    }
}

struct SolidFillPalette {
    fill: Hsla,
    hover: Hsla,
    active: Hsla,
    fg: Hsla,
    disabled_bg: Hsla,
    disabled_fg: Hsla,
}

fn solid_fill(button: BaseButton, palette: SolidFillPalette, interactive: bool) -> BaseButton {
    let b = button
        .bg(palette.fill)
        .text_color(palette.fg)
        .styles(move |styles| {
            styles.disabled(move |d| {
                d.cursor_default()
                    .bg(palette.disabled_bg)
                    .text_color(palette.disabled_fg)
                    .opacity(0.75)
            })
        });
    if interactive {
        b.hover(move |s| s.bg(palette.hover))
            .active(move |s| s.bg(palette.active))
    } else {
        b
    }
}
