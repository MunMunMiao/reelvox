//! Spectrogram header and canvas layout.

use super::*;

impl Render for SpectrogramView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_textures(cx);
        let keep_animating = self.step_reveal();
        schedule_realtime_frame(keep_animating, window);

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
        let compact = pane_width < render::COMPACT_HEADER_W;
        let readout = SharedString::from(self.header_readout(compact, cx));
        let view = cx.entity().downgrade();
        let overflow = self.overflow_menu(&theme, &view, cx);
        let status_color = if self.slots.iter().any(|slot| slot.error.is_some()) {
            theme.err
        } else if self.is_loading() {
            theme.accent
        } else if self.slots.iter().any(|slot| slot.data.is_some()) {
            theme.ok
        } else {
            theme.fg_3
        };
        let header = PaneHeader::new(format!("spectrogram-{}-header", self.tab_id), theme)
            .density(PaneHeaderDensity::Compact)
            .leading(
                StatusDot::new(
                    format!("spectrogram-{}-status-dot", self.tab_id),
                    status_color,
                )
                .size(StatusDotSize::Sm)
                .pulse(self.is_loading()),
            )
            .leading(
                div()
                    .id(format!("spectrogram-{}-readout", self.tab_id))
                    .test_support()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(mono_font_family(cx))
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .text_start(cx)
                    .test_text(readout.clone())
                    .child(readout),
            )
            .trailing(overflow);

        let footer_text = SharedString::from(format!(
            "FFT {} · {}..{} dB",
            self.config.fft_size, self.config.floor_db, self.config.ceiling_db,
        ));
        let footer = PaneFooter::new(format!("spectrogram-{}-footer", self.tab_id), theme).leading(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(mono_font_family(cx))
                .text_size(metrics::FONT_SIZE_2XS)
                .text_color(theme.fg_3)
                .text_start(cx)
                .test_text(footer_text.clone())
                .child(footer_text),
        );

        let mut stack = div()
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden();
        if let Some(error_slot) = self.slots.iter().find(|slot| slot.error.is_some()) {
            let retry_view = view.clone();
            let retry = MonoButton::new(
                format!("spectrogram-{}-retry", self.tab_id),
                self.host.t("spectrogram.error.retry", cx),
            )
            .size(ControlSize::Compact)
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

        if self.slots.is_empty() {
            let empty = EmptyState::new(
                format!("spectrogram-{}-empty", self.tab_id),
                IconName::ChartArea,
                self.host.t("spectrogram.empty.title", cx),
                self.host.t("spectrogram.empty.body", cx),
                theme,
            );
            stack = stack.child(div().flex_1().min_h_0().child(empty));
        } else {
            let frame = Rc::new(self.build_frame(cx));
            let canvas_bg = frame.overlay.bg;
            let canvas_size = Rc::clone(&self.canvas_size);
            let a11y = self.summary_readout(compact, cx);
            let hover_view = view.clone();
            let scroll_view = view.clone();
            let down_view = view.clone();
            let move_view = view.clone();
            let up_view = view.clone();
            let rem_size = window.rem_size();
            let canvas = PlotCanvas::new(
                format!("spectrogram-{}-canvas", self.tab_id),
                move |painter| {
                    canvas_size.set(painter.size());
                    render::paint_spectrogram(painter, &frame.input(), rem_size);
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
                    .w_full()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .relative()
                    .child(canvas),
            );
        }

        div()
            .id(self.id.clone())
            .test_support()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(theme.bg)
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_XS)
            .child(header)
            .child(stack)
            .child(footer)
    }
}
