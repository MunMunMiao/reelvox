//! Built-in archival matte Element Inspector for the default `gpui-fast` backend (`⌘⌥I`).
//!
//! Registers both an app-level [`gpui_kit::InspectorRenderer`] and a [`gpui_kit::DivInspectorState`]
//! element inspector so opening Developer Tools renders live computed box-model geometry, styles,
//! and Rust source locations instead of an empty surface.

use std::fmt::Write as _;

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, Context, DivInspectorState, FontWeight, Inspector, InspectorElementId,
    IntoElement, Pixels, ScrollHandle, SharedString, StyleRefinement, Window, div, px,
};
use rv_components::{
    BadgeVariant, ControlSize, Divider, IconName, MonoButton, MonoButtonVariant, ScrollArea,
    StatusBadge, SurfaceCard,
};
use rv_ui_kit::theme::{ShellTheme, metrics, mono_font_family, tabular_font_features};

const INSPECTOR_HEADER_H: Pixels = px(36.);

/// Install Reelvox's built-in Element Inspector renderer on `gpui-fast`.
pub(crate) fn init(cx: &mut App) {
    cx.register_inspector_element::<DivInspectorState, _, _>(|_window, _cx| {
        move |id: InspectorElementId,
              state: &DivInspectorState,
              _window: &mut Window,
              cx: &mut App| { render_div_inspector_state(&id, state, cx) }
    });

    cx.set_inspector_renderer(Box::new(
        |inspector: &mut Inspector, window: &mut Window, cx: &mut Context<Inspector>| {
            render_inspector_panel(inspector, window, cx)
        },
    ));
}

fn render_inspector_panel(
    inspector: &mut Inspector,
    window: &mut Window,
    cx: &mut Context<Inspector>,
) -> AnyElement {
    let (theme, color_theme) = {
        let shell = ShellTheme::global(cx);
        (shell.theme, shell.color_theme)
    };
    let picking = inspector.is_picking();
    let viewport = window.viewport_size();
    let rem_px = window.rem_size().as_f32();
    let scale = window.scale_factor();

    let scroll = window
        .use_keyed_state("rv-devtools-scroll", cx, |_, _| ScrollHandle::new())
        .read(cx)
        .clone();

    let active_summary = inspector.active_element_id().map(|id| {
        let loc = id.path.source_location;
        (
            SharedString::from(format!("{:?}", id.path.global_id)),
            SharedString::from(format!("{}:{}", loc.file(), loc.line())),
        )
    });

    let state_cards = inspector.render_inspector_states(window, cx);

    let pick_btn = MonoButton::new(
        "devtools-pick-btn",
        if picking { "Picking…" } else { "Pick" },
    )
    .variant(if picking {
        MonoButtonVariant::Primary
    } else {
        MonoButtonVariant::Secondary
    })
    .size(ControlSize::Compact)
    .icon(IconName::Crosshair)
    .build(&theme, cx)
    .on_click(cx.listener(|this, _, window, _| {
        this.start_picking();
        window.refresh();
    }));

    let close_btn = MonoButton::icon_only("devtools-close-btn", IconName::Close, "Close DevTools")
        .variant(MonoButtonVariant::Ghost)
        .size(ControlSize::Compact)
        .build(&theme, cx)
        .on_click(|_, window, cx| {
            window.toggle_inspector(cx);
        });

    let header = div()
        .id("devtools-inspector-header")
        .test_support()
        .h(INSPECTOR_HEADER_H)
        .w_full()
        .flex_shrink_0()
        .px(metrics::SPACE_10)
        .bg(theme.bg_chrome)
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_6)
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_SM)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg)
                        .child("DevTools"),
                )
                .child(StatusBadge::new(
                    "devtools-mode-badge",
                    if picking { "Pick Element" } else { "Locked" },
                    if picking {
                        BadgeVariant::Cue
                    } else {
                        BadgeVariant::Ok
                    },
                    theme,
                )),
        )
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_4)
                .child(pick_btn)
                .child(close_btn),
        );

    let meta_text = SharedString::from(format!(
        "{:.0}×{:.0}px · rem {:.0}px · @{:.0}x · {:?}",
        viewport.width.as_f32(),
        viewport.height.as_f32(),
        rem_px,
        scale,
        color_theme,
    ));

    let mut body = div()
        .w_full()
        .p(metrics::SPACE_10)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_10)
        .child(
            SurfaceCard::subtle(theme)
                .id("devtools-viewport-card")
                .w_full()
                .p(metrics::SPACE_8)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_4)
                .child(section_title("WINDOW", theme))
                .child(
                    div()
                        .font_family(mono_font_family(cx))
                        .font_features(tabular_font_features())
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_2)
                        .child(meta_text),
                ),
        );

    if let Some((global_id, source_loc)) = active_summary {
        body = body.child(
            SurfaceCard::subtle(theme)
                .id("devtools-element-card")
                .w_full()
                .p(metrics::SPACE_8)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_4)
                .child(section_title("ELEMENT", theme))
                .child(
                    div()
                        .font_family(mono_font_family(cx))
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg)
                        .child(global_id),
                )
                .child(
                    div()
                        .font_family(mono_font_family(cx))
                        .text_size(metrics::FONT_SIZE_2XS)
                        .text_color(theme.fg_3)
                        .child(source_loc),
                ),
        );
    } else {
        body = body.child(
            SurfaceCard::subtle(theme)
                .id("devtools-empty-hint")
                .w_full()
                .p(metrics::SPACE_12)
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_2)
                .child("Move the pointer over any UI element and click to inspect computed bounds and CSS styles."),
        );
    }

    if !state_cards.is_empty() {
        body = body.children(state_cards);
    }

    div()
        .id("rv-devtools-inspector")
        .test_support()
        .size_full()
        .bg(theme.bg)
        .text_color(theme.fg)
        .flex_row_dir(cx)
        .child(Divider::vertical(theme))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .child(header)
                .child(Divider::horizontal(theme))
                .child(
                    ScrollArea::new("devtools-inspector-scroll", scroll)
                        .theme(theme)
                        .flex_1()
                        .min_h_0()
                        .child(body),
                ),
        )
        .into_any_element()
}

fn render_div_inspector_state(
    _id: &InspectorElementId,
    state: &DivInspectorState,
    cx: &App,
) -> AnyElement {
    let theme = ShellTheme::global(cx).theme;
    let bounds_line = format_bounds(state.bounds);
    let content_line = format!(
        "{:.1} × {:.1} px",
        state.content_size.width.as_f32(),
        state.content_size.height.as_f32()
    );
    let style_lines = summarize_style(&state.base_style);

    SurfaceCard::subtle(theme)
        .id("devtools-computed-box-card")
        .w_full()
        .p(metrics::SPACE_8)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_6)
        .child(section_title("COMPUTED BOX & STYLE", theme))
        .child(kv_line("bounds", bounds_line, theme, cx))
        .child(kv_line("content", content_line, theme, cx))
        .children(
            style_lines
                .into_iter()
                .map(|(k, v)| kv_line(k, v, theme, cx)),
        )
        .into_any_element()
}

fn section_title(label: &'static str, theme: rv_ui_kit::theme::MonoTheme) -> impl IntoElement {
    div()
        .text_size(metrics::FONT_SIZE_2XS)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg_3)
        .child(label)
}

fn kv_line(
    key: &'static str,
    val: String,
    theme: rv_ui_kit::theme::MonoTheme,
    cx: &App,
) -> AnyElement {
    div()
        .w_full()
        .flex_row_dir(cx)
        .items_start()
        .justify_between()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .flex_shrink_0()
                .font_family(mono_font_family(cx))
                .text_size(metrics::FONT_SIZE_2XS)
                .text_color(theme.fg_3)
                .child(key),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(mono_font_family(cx))
                .font_features(tabular_font_features())
                .text_size(metrics::FONT_SIZE_2XS)
                .text_color(theme.fg)
                .child(SharedString::from(val)),
        )
        .into_any_element()
}

fn format_bounds(b: Bounds<Pixels>) -> String {
    format!(
        "({:.1}, {:.1}) {:.1} × {:.1} px",
        b.origin.x.as_f32(),
        b.origin.y.as_f32(),
        b.size.width.as_f32(),
        b.size.height.as_f32(),
    )
}

fn summarize_style(style: &StyleRefinement) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    if let Some(display) = style.display {
        rows.push(("display", format!("{display:?}")));
    }
    if let Some(dir) = style.flex_direction {
        rows.push(("flex-direction", format!("{dir:?}")));
    }
    if let Some(align) = style.align_items {
        rows.push(("align-items", format!("{align:?}")));
    }
    if let Some(justify) = style.justify_content {
        rows.push(("justify-content", format!("{justify:?}")));
    }
    if style.gap.width.is_some() || style.gap.height.is_some() {
        rows.push((
            "gap",
            format!("{:?} / {:?}", style.gap.width, style.gap.height),
        ));
    }
    if style.size.width.is_some() || style.size.height.is_some() {
        rows.push((
            "size",
            format!("{:?} × {:?}", style.size.width, style.size.height),
        ));
    }
    if let Some(bg) = &style.background {
        rows.push(("background", format!("{bg:?}")));
    }
    if let Some(border) = style.border_color {
        rows.push(("border-color", format!("{border:?}")));
    }
    if style.padding.top.is_some()
        || style.padding.right.is_some()
        || style.padding.bottom.is_some()
        || style.padding.left.is_some()
    {
        let mut s = String::new();
        let _ = write!(
            s,
            "t:{:?} r:{:?} b:{:?} l:{:?}",
            style.padding.top, style.padding.right, style.padding.bottom, style.padding.left
        );
        rows.push(("padding", s));
    }
    if let Some(fs) = style.text.font_size {
        rows.push(("font-size", format!("{fs:?}")));
    }
    if let Some(col) = style.text.color {
        rows.push(("color", format!("{col:?}")));
    }
    rows
}
