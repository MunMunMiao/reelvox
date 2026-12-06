//! Spectrogram header, canvas stack, progress and probe-bar layout.

use super::*;

impl Render for SpectrogramView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_progress();
        self.ensure_textures(cx);
        self.ensure_progress_task(cx);
        self.ensure_playhead(cx);

        let theme = self.host.services().theme(cx);
        let (canvas_w, _) = self.canvas_size.get();
        let pane_width = if canvas_w > 1.0 {
            canvas_w
        } else {
            self.host
                .services()
                .pane_size(&self.tab_id, window, cx)
                .width
                .as_f32()
        };
        let narrow = pane_width < render::NARROW_COLORBAR_HIDE_W;
        let compact = pane_width < render::COMPACT_HEADER_W;
        let readout = self.header_readout(compact, cx);
        let view = cx.entity().downgrade();
        let compare = self.slots.len() >= 2;
        let compare_pair = compare
            && matches!(
                self.state.config.compare_layout,
                CompareLayout::Wipe | CompareLayout::Diff
            );

        let mut trailing: Vec<AnyElement> = Vec::new();
        if self.viewport.is_zoomed() {
            let reset_view = view.clone();
            trailing.push(
                MonoButton::new(
                    SharedString::from(format!("spectrogram-{}-reset-zoom", self.tab_id)),
                    self.host.t("spectrogram.header.resetZoom", cx),
                )
                .size(MonoButtonSize::Xs)
                .variant(MonoButtonVariant::Ghost)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    let _ = reset_view.update(cx, |this, cx| {
                        this.viewport.reset();
                        cx.notify();
                    });
                })
                .into_any_element(),
            );
        }
        if compare_pair {
            let swap_view = view.clone();
            trailing.push(
                MonoButton::icon_only(
                    format!("spectrogram-{}-swap-ab", self.tab_id),
                    IconName::ArrowLeftRight,
                    self.host.t("spectrogram.header.swapAb", cx),
                )
                .size(MonoButtonSize::Xs)
                .variant(MonoButtonVariant::Ghost)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    let _ = swap_view.update(cx, |this, cx| this.swap_ab(cx));
                })
                .into_any_element(),
            );
        }
        let export_view = view.clone();
        let export_label = self.host.t("spectrogram.header.exportPng", cx);
        let export_id = format!("spectrogram-{}-export-png", self.tab_id);
        let export_button = if narrow {
            MonoButton::icon_only(export_id, IconName::Download, export_label)
        } else {
            MonoButton::new(export_id, export_label).icon(IconName::Download)
        };
        trailing.push(
            export_button
                .size(MonoButtonSize::Xs)
                .variant(MonoButtonVariant::Ghost)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    let _ = export_view.update(cx, |this, cx| this.export_png(cx));
                })
                .into_any_element(),
        );

        let trailing = (!trailing.is_empty()).then(|| {
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_4)
                .children(trailing)
                .into_any_element()
        });
        let toggle_view = view.clone();
        let toggle = move |_: &mut Window, cx: &mut App| {
            let _ = toggle_view.update(cx, |this, cx| {
                this.config_open = !this.config_open;
                cx.notify();
            });
        };
        let header = analyzer_header(
            format!("spectrogram-{}-header", self.tab_id),
            readout.clone(),
            format!("spectrogram-{}-readout", self.tab_id),
            trailing,
            format!("spectrogram-{}-config-btn", self.tab_id),
            self.host.t("spectrogram.config.title", cx),
            self.config_open,
            toggle,
            &theme,
            cx,
        );

        let mut stack = div()
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .min_h(px(0.))
            .overflow_hidden();
        if let Some(error_slot) = self.slots.iter().find(|slot| slot.error.is_some()) {
            let retry_view = view.clone();
            let retry = MonoButton::new(
                format!("spectrogram-{}-retry", self.tab_id),
                self.host.t("spectrogram.error.retry", cx),
            )
            .size(MonoButtonSize::Xs)
            .build(&theme, cx)
            .on_click(move |_, _, cx| {
                let _ = retry_view.update(cx, |this, cx| this.restart_analysis(cx));
            });
            stack = stack.child(
                AlertBanner::new(
                    format!("spectrogram-{}-error", self.tab_id),
                    AlertTone::Err,
                    self.host.t("spectrogram.error.title", cx),
                    error_slot.error.clone().unwrap_or_default(),
                    theme,
                )
                .compact()
                .action(retry),
            );
        }
        if self.is_loading() {
            let fraction = self.average_progress();
            stack = stack.child(
                MonoProgress::new(format!("spectrogram-{}-progress", self.tab_id), theme)
                    .size(MonoProgressSize::Xs)
                    .value(fraction * 100.)
                    .accessibility_label(readout.clone())
                    .flex_shrink_0(),
            );
        }

        if self.slots.is_empty() {
            let empty = EmptyState::new(
                format!("spectrogram-{}-empty", self.tab_id),
                IconName::ChartArea,
                self.host.t("spectrogram.empty.title", cx),
                self.host.t("spectrogram.empty.body", cx),
                theme,
            );
            stack = stack.child(div().flex_1().min_h(px(0.)).child(empty));
        } else {
            let frame = Rc::new(self.build_frame(cx));
            let canvas_bg = frame.overlay.bg;
            let canvas_size = Rc::clone(&self.canvas_size);
            let a11y = readout.clone();
            let hover_view = view.clone();
            let scroll_view = view.clone();
            let down_view = view.clone();
            let move_view = view.clone();
            let up_view = view.clone();
            let canvas = PlotCanvas::new(
                format!("spectrogram-{}-canvas", self.tab_id),
                move |painter| {
                    canvas_size.set(painter.size());
                    render::paint_spectrogram(painter, &frame.input());
                },
            )
            .bg(canvas_bg)
            .a11y_label(SharedString::from(a11y))
            .on_hover_sized(move |point, _, cx| {
                let _ = hover_view.update(cx, |this, cx| this.set_hover(point, cx));
            })
            .on_scroll(move |event, _, cx| {
                let _ = scroll_view.update(cx, |this, cx| this.on_scroll(&event, cx));
            })
            .on_mouse_down(move |event, window, cx| {
                let _ = down_view.update(cx, |this, cx| this.on_mouse_down(&event, window, cx));
            })
            .on_mouse_move(move |event, _, cx| {
                let _ = move_view.update(cx, |this, cx| this.on_mouse_move(&event, cx));
            })
            .on_mouse_up(move |event, _, cx| {
                let _ = up_view.update(cx, |this, cx| this.on_mouse_up(&event, cx));
            });
            stack = stack.child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .relative()
                    .child(canvas),
            );
        }

        let probe = self.probe_text(cx);
        let probe_bar = div()
            .id(format!("spectrogram-{}-probe", self.tab_id))
            .test_support()
            .h(metrics::CONTROL_H_XS)
            .flex_shrink_0()
            .px(metrics::SPACE_8)
            .flex_row_dir(cx)
            .items_center()
            .border_t(px(1.))
            .border_color(theme.border)
            .text_size(metrics::FONT_SIZE_2XS)
            .text_color(theme.fg_3)
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(probe);
        stack = stack.child(probe_bar);

        let mut root = div()
            .id(self.id.clone())
            .test_support()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(theme.bg_panel)
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_XS)
            .on_key_down(cx.listener(|view, event: &gpui_kit::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && view.config_open {
                    view.config_open = false;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(header)
            .child(stack);
        if self.config_open {
            root = root.child(self.config_popover(cx, &theme, &view));
        }
        root
    }
}
