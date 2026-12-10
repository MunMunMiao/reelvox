use super::*;
use crate::theme::apply_theme_to_gpui;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::base::test_support::texts;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Context, Render, TestAppContext, size};
use rv_core::{ColorThemeId, Locale, RgbaColor, ThemePreference, UiFontSize};

struct BlockSettingsHarness {
    open: bool,
    mode: usize,
    gain: usize,
    show_grid: bool,
    palette: &'static str,
    include_conditional_drill: bool,
    checked_cols: [bool; 3],
    offset: i32,
    reset_count: usize,
    footer_clicks: usize,
    theme: MonoTheme,
}

impl BlockSettingsHarness {
    fn new(theme: MonoTheme) -> Self {
        Self {
            open: false,
            mode: 0,
            gain: 0,
            show_grid: true,
            palette: "spek",
            include_conditional_drill: true,
            checked_cols: [true, true, false],
            offset: 0,
            reset_count: 0,
            footer_clicks: 0,
            theme,
        }
    }
}

impl Render for BlockSettingsHarness {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let theme = self.theme;
        let palette_label = match self.palette {
            "magma" => "Magma",
            "mono" => "Mono",
            _ => "Spek",
        };
        let swatch = BlockSettingsSwatch::from_rgba_stops(&[
            RgbaColor::rgb(18, 26, 98),
            RgbaColor::rgb(56, 192, 92),
            RgbaColor::rgb(238, 62, 34),
        ]);

        let mut display = BlockSettingsSection::titled("Display")
            .row(BlockSettingsRow::drill(
                "bs-drill-palette",
                "palette",
                "Palette",
                palette_label,
                Some(swatch.clone()),
                ["spek", "magma", "mono"]
                    .into_iter()
                    .map(|choice| {
                        let view = view.clone();
                        let label = match choice {
                            "magma" => "Magma",
                            "mono" => "Mono",
                            _ => "Spek",
                        };
                        BlockSettingsOption::new(
                            format!("bs-opt-{choice}"),
                            label,
                            self.palette == choice,
                            move |_, cx| {
                                view.update(cx, |this, cx| {
                                    this.palette = choice;
                                    cx.notify();
                                });
                            },
                        )
                        .swatch(Some(swatch.clone()))
                    })
                    .collect(),
            ))
            .row(BlockSettingsRow::segmented_with_hint(
                "bs-mode",
                "Sizing",
                vec![
                    BlockSettingsSegment::new("bs-mode-auto", "Auto-fit"),
                    BlockSettingsSegment::new("bs-mode-fixed", "Fixed"),
                ],
                self.mode,
                if self.mode == 0 {
                    "Scale columns proportionally"
                } else {
                    "Fixed pixel widths"
                },
                {
                    let view = view.clone();
                    move |index, _, cx| {
                        view.update(cx, |this, cx| {
                            this.mode = index;
                            cx.notify();
                        });
                    }
                },
            ))
            .row(BlockSettingsRow::segmented_inline(
                "bs-gain",
                "Gain",
                vec![
                    BlockSettingsSegment::new("bs-gain-1", "1×"),
                    BlockSettingsSegment::new("bs-gain-2", "2×"),
                    BlockSettingsSegment::new("bs-gain-4", "4×"),
                ],
                self.gain,
                {
                    let view = view.clone();
                    move |index, _, cx| {
                        view.update(cx, |this, cx| {
                            this.gain = index;
                            cx.notify();
                        });
                    }
                },
            ))
            .row(BlockSettingsRow::switch(
                "bs-grid",
                "Show grid",
                self.show_grid,
                {
                    let view = view.clone();
                    move |checked, _, cx| {
                        view.update(cx, |this, cx| {
                            this.show_grid = checked;
                            cx.notify();
                        });
                    }
                },
            ))
            .row(BlockSettingsRow::stepper(
                "Offset",
                format!("{} ms", self.offset),
                "bs-offset-minus",
                "-100",
                {
                    let view = view.clone();
                    move |_, cx| {
                        view.update(cx, |this, cx| {
                            this.offset -= 100;
                            cx.notify();
                        });
                    }
                },
                "bs-offset-plus",
                "+100",
                {
                    let view = view.clone();
                    move |_, cx| {
                        view.update(cx, |this, cx| {
                            this.offset += 100;
                            cx.notify();
                        });
                    }
                },
            ));

        if self.include_conditional_drill {
            let view = view.clone();
            display = display.row(BlockSettingsRow::drill(
                "bs-drill-compare",
                "compare",
                "Compare",
                "Stack",
                None,
                vec![BlockSettingsOption::new(
                    "bs-opt-stack",
                    "Stack",
                    true,
                    move |_, cx| {
                        view.update(cx, |_, cx| cx.notify());
                    },
                )],
            ));
        }

        let visible_count = self.checked_cols.iter().filter(|c| **c).count();
        let columns_section = BlockSettingsSection::titled("Columns")
            .badge(format!("{visible_count}/3"))
            .row(BlockSettingsRow::checklist_grid(
                2,
                ["Title", "Artist", "Year"]
                    .into_iter()
                    .enumerate()
                    .map(|(ix, label)| {
                        let checked = self.checked_cols[ix];
                        let disabled = checked && visible_count <= 1;
                        let view = view.clone();
                        BlockSettingsCheckItem::new(
                            format!("bs-col-{ix}"),
                            label,
                            checked,
                            move |next, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.checked_cols[ix] = next;
                                    cx.notify();
                                });
                            },
                        )
                        .disabled(disabled)
                    })
                    .collect(),
            ));

        let popover = BlockSettingsPopover::new(
            "bs-popover",
            "bs-trigger",
            "Block settings",
            "Block Settings",
            theme,
        )
        .open(self.open)
        .back_label("Back")
        .reset("bs-reset", "Reset defaults", {
            let view = view.clone();
            move |_, cx| {
                view.update(cx, |this, cx| {
                    this.mode = 0;
                    this.show_grid = true;
                    this.palette = "spek";
                    this.checked_cols = [true, true, false];
                    this.offset = 0;
                    this.reset_count += 1;
                    cx.notify();
                });
            }
        })
        .footer_action(BlockSettingsFooterAction::new(
            "bs-footer-export",
            IconName::Download,
            "Export PNG",
            {
                let view = view.clone();
                move |_, cx| {
                    view.update(cx, |this, cx| {
                        this.footer_clicks += 1;
                        cx.notify();
                    });
                }
            },
        ))
        .on_open_change(move |open, _, cx| {
            view.update(cx, |this, cx| {
                this.open = open;
                cx.notify();
            });
        })
        .section(display)
        .section(columns_section);

        div()
            .id("bs-root")
            .test_support()
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .items_end()
            .justify_between()
            .child(popover)
            .child(div().id("bs-outside").test_support().w(px(60.)).h(px(30.)))
    }
}

fn init_env(cx: &mut TestAppContext, locale: Locale, font_size: UiFontSize) -> MonoTheme {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        apply_theme_to_gpui(
            ColorThemeId::StudioStone,
            ThemePreference::Light,
            locale,
            false,
            font_size,
            cx,
        );
    });
    MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Light, false)
}

#[gpui_kit::test]
fn trigger_toggles_cleanly_and_escape_pops_drill_before_closing(cx: &mut TestAppContext) {
    let theme = init_env(cx, Locale::EnUs, UiFontSize::Default);
    let (window, entity) =
        crate::test_support::open_test_window(cx, Some(size(px(520.), px(640.))), |_, cx| {
            cx.new(|_| BlockSettingsHarness::new(theme))
        });

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("bs-popover").is_none());

        // First trigger click opens.
        window.click("bs-trigger", cx);
        window.render_frame(cx);
        assert!(window.try_find("bs-popover").is_some());
        assert!(entity.read(cx).open);

        // Second trigger click closes cleanly without flicker/reopen.
        window.click("bs-trigger", cx);
        window.render_frame(cx);
        assert!(window.try_find("bs-popover").is_none());
        assert!(!entity.read(cx).open);

        // Reopen, enter drill sub-page, Escape pops to root (popover stays open),
        // second Escape closes popover.
        window.click("bs-trigger", cx);
        window.render_frame(cx);
        window.click("bs-drill-palette", cx);
        window.render_frame(cx);
        assert!(window.try_find("bs-opt-magma").is_some());
        assert!(window.try_find("bs-mode").is_none());

        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("bs-popover").is_some(),
            "first Escape from drill sub-page must keep popover open"
        );
        assert!(
            window.try_find("bs-mode").is_some(),
            "first Escape must return to root view"
        );

        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("bs-popover").is_none(),
            "second Escape must close the popover"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn controls_multi_toggle_without_closing_and_stale_subpage_falls_back(cx: &mut TestAppContext) {
    let theme = init_env(cx, Locale::EnUs, UiFontSize::Default);
    let (window, entity) =
        crate::test_support::open_test_window(cx, Some(size(px(520.), px(640.))), |_, cx| {
            cx.new(|_| BlockSettingsHarness::new(theme))
        });

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("bs-trigger", cx);
        window.render_frame(cx);

        // Drill row, segmented control, and footer honor CONTROL_H_MD row height and a11y labels.
        let min_row_h = metrics::CONTROL_H_MD.to_pixels(window.rem_size());
        assert!(
            window.find("bs-drill-palette").bounds().size.height >= min_row_h - px(0.5),
            "drill row must meet CONTROL_H_MD ({min_row_h:?})"
        );
        assert!(
            window.find("bs-mode").bounds().size.height >= min_row_h - px(0.5),
            "segmented control must meet CONTROL_H_MD ({min_row_h:?})"
        );
        assert!(
            window.find("bs-footer-export").bounds().size.height >= min_row_h - px(0.5),
            "footer action must meet CONTROL_H_MD ({min_row_h:?})"
        );
        assert_eq!(
            window.find("bs-drill-palette").label(),
            Some("Palette: Spek")
        );
        assert_eq!(window.find("bs-footer-export").label(), Some("Export PNG"));

        // Drill select updates value, auto-returns to root, keeps popover open.
        window.click("bs-drill-palette", cx);
        window.render_frame(cx);
        assert_eq!(window.find("bs-opt-magma").label(), Some("Magma"));
        window.click("bs-opt-magma", cx);
        window.render_frame(cx);
        assert_eq!(entity.read(cx).palette, "magma");
        assert_eq!(
            window.find("bs-drill-palette").label(),
            Some("Palette: Magma")
        );
        assert!(window.try_find("bs-popover").is_some());
        assert!(window.try_find("bs-mode").is_some());

        // Segmented (stacked + inline), Switch, Stepper, and ChecklistGrid all stay open.
        window.click("bs-mode-fixed", cx);
        window.click("bs-gain-2", cx);
        window.click("bs-grid", cx);
        window.click("bs-offset-plus", cx);
        window.click("bs-col-2", cx);
        window.click("bs-col-1", cx);
        window.click("bs-col-2", cx);
        window.render_frame(cx);
        assert!(window.try_find("bs-popover").is_some());
        assert_eq!(entity.read(cx).mode, 1);
        assert_eq!(entity.read(cx).gain, 1);
        assert!(!entity.read(cx).show_grid);
        assert_eq!(entity.read(cx).offset, 100);
        assert_eq!(entity.read(cx).checked_cols, [true, false, false]);

        // Last remaining visible column checkbox is disabled and ignores clicks.
        assert_eq!(window.find("bs-col-0").disabled(), Some(true));
        window.click("bs-col-0", cx);
        window.render_frame(cx);
        assert_eq!(entity.read(cx).checked_cols, [true, false, false]);

        // Reset restores defaults and keeps popover open.
        window.click("bs-reset", cx);
        window.render_frame(cx);
        assert_eq!(entity.read(cx).reset_count, 1);
        assert_eq!(entity.read(cx).palette, "spek");
        assert!(window.try_find("bs-popover").is_some());

        // Stale sub-page gracefully falls back to root when its drill item disappears.
        window.click("bs-drill-compare", cx);
        window.render_frame(cx);
        assert!(window.try_find("bs-opt-stack").is_some());
        entity.update(cx, |this, cx| {
            this.include_conditional_drill = false;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window.try_find("bs-mode").is_some(),
            "disappearing sub-page must fall back to root view"
        );

        // Footer action fires and closes popover when close_on_click is true.
        window.click("bs-footer-export", cx);
        window.render_frame(cx);
        assert_eq!(entity.read(cx).footer_clicks, 1);
        assert!(window.try_find("bs-popover").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn scales_with_ui_font_size_and_supports_rtl_without_overflow(cx: &mut TestAppContext) {
    let mut widths = Vec::new();
    for (locale, font_size) in [
        (Locale::EnUs, UiFontSize::Compact),
        (Locale::EnUs, UiFontSize::Default),
        (Locale::EnUs, UiFontSize::Large),
        (Locale::Ar, UiFontSize::ExtraLarge),
    ] {
        let theme = init_env(cx, locale, font_size);
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(640.), px(720.))), |_, cx| {
                cx.new(|_| {
                    let mut h = BlockSettingsHarness::new(theme);
                    h.open = true;
                    h
                })
            });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let bounds = window.find("bs-popover").bounds();
            let expected_w = BLOCK_SETTINGS_W.to_pixels(window.rem_size());
            assert!(
                (bounds.size.width - expected_w).abs() <= px(2.),
                "{locale:?}/{font_size:?}: expected width {expected_w:?}, got {:?}",
                bounds.size.width
            );
            assert!(
                bounds.right() <= px(640.) + px(1.) && bounds.left() >= px(-1.),
                "popover must stay within viewport: {bounds:?}"
            );
            assert!(
                texts(window).iter().any(|t| t.text() == "Block Settings"),
                "header title must paint visibly"
            );
            widths.push(bounds.size.width);
        })
        .unwrap();
    }
    assert!(
        widths[0] < widths[1] && widths[1] < widths[2] && widths[2] < widths[3],
        "popover width must increase monotonically across UiFontSize steps: {widths:?}"
    );
}

#[gpui_kit::test]
fn short_viewport_clamps_popover_height_within_bounds(cx: &mut TestAppContext) {
    let theme = init_env(cx, Locale::EnUs, UiFontSize::Default);
    let (window, _) =
        crate::test_support::open_test_window(cx, Some(size(px(520.), px(320.))), |_, cx| {
            cx.new(|_| {
                let mut h = BlockSettingsHarness::new(theme);
                h.open = true;
                h
            })
        });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window.find("bs-popover").bounds();
        assert!(
            bounds.bottom() <= px(320.) + px(1.) && bounds.top() >= px(-1.),
            "short viewport must clamp popover inside window bounds: {bounds:?}"
        );
        // Header and footer remain sticky and visible even when the inner body scrolls.
        assert!(window.find("bs-reset").visible());
        assert!(window.find("bs-footer-export").visible());
    })
    .unwrap();
}
