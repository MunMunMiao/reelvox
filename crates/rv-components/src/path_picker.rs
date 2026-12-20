//! Read-only filesystem path field ([`PathPickerField`]) with UTF-8 middle truncation,
//! [`PathMode`], [`PathStatus`] [`StatusBadge`], Browse / Copy / Reveal / Clear actions,
//! and `ExternalPaths` drag-over `60ms` highlight.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::base::animation::Lerp as _;
use gpui_kit::base::{
    LogicalStyledExt as _, StyledExt as _, TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, DragMoveEvent, ElementId, ExternalPaths, FontWeight, IntoElement, ParentElement,
    RenderOnce, Role, SharedString, StyleRefinement, Styled, Window, div,
};

use super::badges::{BadgeSize, BadgeVariant, StatusBadge};
use super::button::{MonoButton, MonoButtonVariant};
use super::clipboard::MonoClipboard;
use super::control_size::ControlSize;
use super::tooltip::build_shell_tooltip;
use rv_ui_kit::elevation::status_ring_shadows;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics};

const DEFAULT_MAX_DISPLAY_CHARS: usize = 44;

/// Target filesystem entry kind for [`PathPickerField`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PathMode {
    #[default]
    Folder,
    File,
}

/// Validation status displayed on [`PathPickerField`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PathStatus {
    #[default]
    Valid,
    Missing,
    Unreadable,
}

/// Truncates a filesystem path in the middle while preserving the trailing leaf segment
/// (UTF-8 character-boundary safe).
pub fn middle_truncate_path(path: &str, max_chars: usize) -> String {
    let total = path.chars().count();
    let cap = max_chars.max(8);
    if total <= cap {
        return path.to_owned();
    }

    let sep_pos = path.rfind(['/', '\\']);
    let (prefix_str, sep_char, leaf_str) = match sep_pos {
        Some(idx) if idx + 1 < path.len() => {
            let sep = path[idx..].chars().next().unwrap_or('/');
            (&path[..idx], Some(sep), &path[idx + sep.len_utf8()..])
        }
        _ => (path, None, ""),
    };

    if let Some(sep) = sep_char {
        let leaf_len = leaf_str.chars().count();
        // Reserve room for `…` + separator + leaf.
        let overhead = 2 + leaf_len;
        if overhead < cap {
            let keep_prefix = cap - overhead;
            let lead: String = prefix_str.chars().take(keep_prefix).collect();
            return format!("{lead}…{sep}{leaf_str}");
        }
        // Leaf alone exceeds budget: keep leading ellipsis + middle-truncated leaf.
        let leaf_budget = cap.saturating_sub(2).max(4);
        let head = leaf_budget / 2;
        let tail = leaf_budget - head;
        let start: String = leaf_str.chars().take(head).collect();
        let end: String = leaf_str
            .chars()
            .skip(leaf_len.saturating_sub(tail))
            .collect();
        return format!("…{sep}{start}…{end}");
    }

    let body = cap.saturating_sub(1);
    let head = body / 2;
    let tail = body - head;
    let start: String = path.chars().take(head).collect();
    let end: String = path.chars().skip(total.saturating_sub(tail)).collect();
    format!("{start}…{end}")
}

type PathActionCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type DropPathCallback = Rc<dyn Fn(PathBuf, &mut Window, &mut App)>;

/// Read-only path picker field with Browse, optional Copy/Reveal/Clear triggers, status badge,
/// full-path tooltip, middle truncation preserving the leaf name, and external drag-and-drop.
#[derive(IntoElement)]
pub struct PathPickerField {
    id: ElementId,
    theme: MonoTheme,
    mode: PathMode,
    status: PathStatus,
    status_label: Option<SharedString>,
    show_valid_badge: bool,
    path: Option<SharedString>,
    placeholder: SharedString,
    browse_label: SharedString,
    accessibility_label: Option<SharedString>,
    max_display_chars: usize,
    copyable: bool,
    clearable: bool,
    disabled: bool,
    on_browse: Option<PathActionCallback>,
    on_reveal: Option<PathActionCallback>,
    on_clear: Option<PathActionCallback>,
    on_drop_path: Option<DropPathCallback>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(PathPickerField, id, mode, status, disabled);

impl PathPickerField {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            theme,
            mode: PathMode::Folder,
            status: PathStatus::Valid,
            status_label: None,
            show_valid_badge: false,
            path: None,
            placeholder: SharedString::from("No path selected"),
            browse_label: SharedString::from("Browse"),
            accessibility_label: None,
            max_display_chars: DEFAULT_MAX_DISPLAY_CHARS,
            copyable: false,
            clearable: false,
            disabled: false,
            on_browse: None,
            on_reveal: None,
            on_clear: None,
            on_drop_path: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        mode: PathMode;
        status: PathStatus;
        opt_into status_label: SharedString;
        show_valid_badge: bool;
        opt_into path: SharedString;
        into placeholder: SharedString;
        into browse_label: SharedString;
        opt_into accessibility_label: SharedString;
        max_display_chars: usize;
        copyable: bool;
        clearable: bool;
        disabled: bool;
        opt_rc on_browse: (&mut Window, &mut App);
        opt_rc on_reveal: (&mut Window, &mut App);
        opt_rc on_clear: (&mut Window, &mut App);
        opt_rc on_drop_path: (PathBuf, &mut Window, &mut App);
    }
}

impl_styled!(PathPickerField);

impl RenderOnce for PathPickerField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let has_path = self.path.as_ref().is_some_and(|p| !p.is_empty());
        let full_path = self.path.filter(|p| !p.is_empty());
        let display_text = full_path
            .as_ref()
            .map(|p| SharedString::from(middle_truncate_path(p.as_ref(), self.max_display_chars)))
            .unwrap_or_else(|| self.placeholder.clone());

        let drag_hovered =
            window.use_keyed_state((self.id.clone(), "path-drag-hover"), cx, |_, _| false);
        let active_drag = *drag_hovered.read(cx);
        let drag_t = if !self.disabled && motion::should_animate(cx) {
            motion::sample_bool(
                (self.id.clone(), "path-drag-t"),
                active_drag,
                motion::transition_fast(),
                window,
                cx,
            )
        } else if !self.disabled && active_drag {
            1.0
        } else {
            0.0
        };

        let status_id: SharedString = format!("{:?}-status", self.id).into();
        let status_badge = match self.status {
            PathStatus::Valid if self.show_valid_badge && has_path => {
                let text = self
                    .status_label
                    .clone()
                    .unwrap_or_else(|| SharedString::from("Valid"));
                Some(StatusBadge::new(status_id, text, BadgeVariant::Ok, theme).size(BadgeSize::Xs))
            }
            PathStatus::Valid => None,
            PathStatus::Missing => {
                let text = self
                    .status_label
                    .clone()
                    .unwrap_or_else(|| SharedString::from("Missing"));
                Some(
                    StatusBadge::new(status_id, text, BadgeVariant::Warn, theme)
                        .size(BadgeSize::Xs),
                )
            }
            PathStatus::Unreadable => {
                let text = self
                    .status_label
                    .clone()
                    .unwrap_or_else(|| SharedString::from("Unreadable"));
                Some(
                    StatusBadge::new(status_id, text, BadgeVariant::Err, theme).size(BadgeSize::Xs),
                )
            }
        };

        let mode_icon = match self.mode {
            PathMode::Folder => IconName::Folder,
            PathMode::File => IconName::FileText,
        };
        let base_border = match self.status {
            PathStatus::Valid => theme.input_border,
            PathStatus::Missing => theme.warn,
            PathStatus::Unreadable => theme.err,
        };
        let emphasis_alpha = if self.status != PathStatus::Valid {
            1.0
        } else {
            drag_t
        };
        let border_color = if drag_t > 0.0 {
            base_border.lerp(&theme.accent, drag_t)
        } else {
            base_border
        };

        let full_for_tip = full_path.clone();
        let copy_btn = (self.copyable && has_path && !self.disabled).then(|| {
            let value = full_path.clone().unwrap_or_default();
            MonoClipboard::new((self.id.clone(), "copy"), theme)
                .value(value)
                .accessibility_label("Copy path")
                .tooltip("Copy path")
        });

        let reveal_btn = self.on_reveal.filter(|_| has_path).map(|cb| {
            MonoButton::icon_only(
                (self.id.clone(), "reveal"),
                IconName::FolderOpen,
                "Reveal in file manager",
            )
            .variant(MonoButtonVariant::Ghost)
            .size(ControlSize::Compact)
            .build(&theme, cx)
            .disabled(self.disabled)
            .on_click(move |_, window, cx| cb(window, cx))
        });

        let clear_btn = self
            .on_clear
            .filter(|_| self.clearable && has_path)
            .map(|cb| {
                MonoButton::icon_only((self.id.clone(), "clear"), IconName::X, "Clear path")
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .disabled(self.disabled)
                    .on_click(move |_, window, cx| cb(window, cx))
            });

        let browse_btn = {
            let btn = MonoButton::new((self.id.clone(), "browse"), self.browse_label)
                .icon(mode_icon)
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Default)
                .build(&theme, cx)
                .disabled(self.disabled);
            match self.on_browse {
                Some(cb) => btn.on_click(move |_, window, cx| cb(window, cx)),
                None => btn,
            }
        };

        let a11y_name = match (&self.accessibility_label, &full_path) {
            (Some(label), Some(p)) => SharedString::from(format!("{label}: {p}")),
            (Some(label), None) => label.clone(),
            (None, Some(p)) => p.clone(),
            (None, None) => self.placeholder.clone(),
        };

        let drag_move_state = drag_hovered.clone();
        let drag_exit_state = drag_hovered.clone();
        let drag_drop_state = drag_hovered;
        let on_drop_path = self.on_drop_path;
        let accent = theme.accent;
        let accent_soft = theme.accent_soft;

        let field_box = div()
            .id((self.id.clone(), "display"))
            .test_support()
            .flex_1()
            .min_w_0()
            .h(metrics::CONTROL_H_MD)
            .px(metrics::SPACE_10)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .rounded(metrics::RADIUS_CONTROL)
            .bg(if drag_t > 0.0 {
                theme.bg_subtle.lerp(&accent_soft, drag_t)
            } else {
                theme.bg_subtle
            })
            .border_1()
            .border_color(border_color)
            .when(emphasis_alpha > 0.01, |el| {
                el.shadow(status_ring_shadows(border_color, emphasis_alpha))
            })
            .when_some(full_for_tip, |el, tip| {
                el.tooltip(move |_, cx| build_shell_tooltip(tip.clone(), cx))
            })
            .child(Icon::new(mode_icon).xsmall().text_color(if self.disabled {
                theme.fg_3
            } else {
                theme.fg_2
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_start(cx)
                    .text_size(metrics::FONT_SIZE_SM)
                    .font_weight(FontWeight::NORMAL)
                    .text_color(if !has_path || self.disabled {
                        theme.fg_3
                    } else {
                        theme.fg
                    })
                    .child(display_text.clone().test_text(display_text)),
            )
            .when_some(status_badge, |el, b| el.child(b))
            .when_some(copy_btn, |el, b| el.child(b))
            .when_some(clear_btn, |el, b| el.child(b))
            .when_some(reveal_btn, |el, b| el.child(b));

        div()
            .id(self.id)
            .role(Role::Group)
            .aria_label(a11y_name)
            .when_some(self.status_label, |el, s| el.aria_description(s))
            .w_full()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .when(self.disabled, |el| el.opacity(0.55))
            .when(!self.disabled, |el| {
                el.drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style
                        .rounded(metrics::RADIUS_CONTROL)
                        .shadow(status_ring_shadows(accent, 1.0))
                        .bg(accent_soft)
                })
                .on_drag_move::<ExternalPaths>(
                    move |ev: &DragMoveEvent<ExternalPaths>, window, cx| {
                        let inside = ev.bounds.contains(&ev.event.position);
                        if *drag_move_state.read(cx) != inside {
                            drag_move_state.update(cx, |v, _| *v = inside);
                            window.refresh();
                        }
                    },
                )
                .on_file_drop_exit(move |_, window, cx| {
                    if *drag_exit_state.read(cx) {
                        drag_exit_state.update(cx, |v, _| *v = false);
                        window.refresh();
                    }
                })
                .on_drop::<ExternalPaths>(move |paths, window, cx| {
                    drag_drop_state.update(cx, |v, _| *v = false);
                    if let (Some(cb), Some(first)) = (&on_drop_path, paths.paths().first().cloned())
                    {
                        cb(first, window, cx);
                    }
                    window.refresh();
                })
            })
            .child(field_box)
            .child(div().flex_shrink_0().child(browse_btn))
            .refine_style(&self.style)
            .test_support()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        Context, ExternalPaths, FileDropEvent, PlatformInput, Render, TestAppContext, px, size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::{Cell, RefCell};

    #[test]
    fn middle_truncate_preserves_leaf_and_utf8_boundaries() {
        let short = "/Users/ada/Music";
        assert_eq!(middle_truncate_path(short, 44), short);

        let long =
            "/Users/ada/Documents/Collections/Classical/Symphonies/Beethoven/No.9 in D Minor";
        let truncated = middle_truncate_path(long, 32);
        assert!(truncated.ends_with("/No.9 in D Minor"), "got: {truncated}");
        assert!(
            truncated.chars().count() <= 32,
            "len={}",
            truncated.chars().count()
        );

        let cjk = "/用户/音乐库/无损专辑/2026精选收藏/最终混音测试版.flac";
        let cjk_t = middle_truncate_path(cjk, 22);
        assert!(cjk_t.ends_with("/最终混音测试版.flac"), "got: {cjk_t}");
    }

    struct PickerHarness {
        path: Option<SharedString>,
        status: PathStatus,
        browses: Rc<Cell<usize>>,
        dropped: Rc<RefCell<Option<PathBuf>>>,
        theme: MonoTheme,
    }

    impl Render for PickerHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let browses = Rc::clone(&self.browses);
            let dropped = Rc::clone(&self.dropped);
            let view = cx.entity();
            div().p_4().w_full().child(
                PathPickerField::new("lib-path", self.theme)
                    .mode(PathMode::Folder)
                    .status(self.status)
                    .show_valid_badge(true)
                    .copyable(true)
                    .clearable(true)
                    .max_display_chars(30)
                    .when_some(self.path.clone(), |p, v| p.path(v))
                    .on_browse(move |_, _| browses.set(browses.get() + 1))
                    .on_clear({
                        let view = view.clone();
                        move |_, cx| {
                            view.update(cx, |s, cx| {
                                s.path = None;
                                cx.notify();
                            });
                        }
                    })
                    .on_drop_path(move |pb, _, _| {
                        *dropped.borrow_mut() = Some(pb);
                    }),
            )
        }
    }

    #[gpui_kit::test]
    fn path_picker_renders_status_truncation_browse_clear_and_external_drop(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let browses = Rc::new(Cell::new(0));
        let dropped = Rc::new(RefCell::new(None));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(480.), px(140.))),
            |_, cx| {
                let browses = Rc::clone(&browses);
                let dropped = Rc::clone(&dropped);
                cx.new(|_| PickerHarness {
                    path: Some(SharedString::from(
                        "/Users/ada/Audio/Collections/LosslessLibrary",
                    )),
                    status: PathStatus::Missing,
                    browses,
                    dropped,
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let picker = window.find("lib-path");
            assert_eq!(
                picker.label(),
                Some("/Users/ada/Audio/Collections/LosslessLibrary")
            );
            assert!(
                texts(window)
                    .iter()
                    .any(|t| t.text().ends_with("/LosslessLibrary"))
            );
            assert!(texts(window).iter().any(|t| t.text() == "Missing"));

            window.click((ElementId::from("lib-path"), "browse"), cx);
            assert_eq!(browses.get(), 1);

            let drop_pos = window.find("lib-path").bounds().center();
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Entered {
                    position: drop_pos,
                    paths: ExternalPaths(vec![PathBuf::from("/tmp/MusicDrop")].into()),
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Submit { position: drop_pos }),
                cx,
            );
            assert_eq!(
                dropped.borrow().as_deref(),
                Some(std::path::Path::new("/tmp/MusicDrop"))
            );

            window.click((ElementId::from("lib-path"), "clear"), cx);
            window.render_frame(cx);
            assert!(texts(window).iter().any(|t| t.text() == "No path selected"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn path_picker_keeps_constant_inner_bounds_across_valid_and_invalid_status(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(480.), px(140.))),
            |_, cx| {
                cx.new(|_| PickerHarness {
                    path: Some(SharedString::from("/Users/ada/Audio/LosslessLibrary")),
                    status: PathStatus::Valid,
                    browses: Rc::new(Cell::new(0)),
                    dropped: Rc::new(RefCell::new(None)),
                    theme,
                })
            },
        );

        let before = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find((ElementId::from("lib-path"), "copy")).bounds()
            })
            .unwrap();

        for status in [PathStatus::Missing, PathStatus::Unreadable] {
            entity.update(cx, |v, cx| {
                v.status = status;
                cx.notify();
            });
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let after = window.find((ElementId::from("lib-path"), "copy")).bounds();
                assert_eq!(
                    after, before,
                    "PathPickerField inner buttons must have 0px layout shift on {status:?}"
                );
            })
            .unwrap();
        }
    }
}
