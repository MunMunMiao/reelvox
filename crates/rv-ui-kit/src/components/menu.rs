//! Cascading menu and submenu primitive (`MonoMenu` / `MonoSubmenu`) backed by
//! `gpui_kit::component::menu::PopupMenu`.
//!
//! Provides a thin Layer-2 wrapper around `gpui-component`'s `PopupMenu` so app
//! and plugin crates never touch raw `PopupMenuItem::*` or hand-roll submenu
//! state machines:
//! - Arbitrary-depth recursive submenus via `MonoSubmenu::submenu(...)` with
//!   upstream `.extend_beyond_window()`, RTL auto-flip placement, and
//!   `POPUP_PRIORITY + 1` layering.
//! - Cached `Entity<PopupMenu>` keyed by `(session, close_epoch, layout_dir)` so
//!   rerenders preserve active selection and open submenus while fresh opens
//!   always start clean.
//! - Automatic modal occlusion dismissal (`dismiss_popup_menu_on_modal`),
//!   exact-once `on_dismiss` firing, and focus restoration that yields when an
//!   item handler moves focus to a dialog or inline editor.
//! - Defaults to `Side::Right` checkmarks so items with both a leading icon and
//!   `checked(true)` display both cleanly.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::actions::Cancel;
use gpui_kit::base::{LayoutDirection, Side, TestSupportExt as _};
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, App, DismissEvent, ElementId, Entity, FocusHandle, Focusable as _, IntoElement,
    ParentElement, Pixels, Point, RenderOnce, SharedString, Subscription, WeakFocusHandle, Window,
    div, px,
};

use super::context_popup::ContextPopup;
use super::menu_row::{MonoPopupMenuItem, mono_popup_menu_header};
use super::overlay_layer::{OverlayLayerRegistry, dismiss_popup_menu_on_modal};
use crate::theme::{MonoTheme, metrics};

const DEFAULT_SUBMENU_MIN_W: Pixels = px(212.);
const DEFAULT_SUBMENU_MAX_H: Pixels = px(320.);
const MIN_VIEWPORT_MAX_H: Pixels = px(120.);

type DismissCallback = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    session: Option<u64>,
    close_epoch: u64,
    direction: LayoutDirection,
}

#[derive(Default)]
struct MonoMenuCache {
    key: Option<CacheKey>,
    menu: Option<Entity<PopupMenu>>,
    dismiss_sub: Option<Subscription>,
    on_escape_dismiss: Option<DismissCallback>,
    on_close_dismiss: Option<DismissCallback>,
}

/// Entry inside a [`MonoMenu`] or [`MonoSubmenu`].
pub enum MonoMenuEntry {
    Item(Box<MonoPopupMenuItem>),
    Submenu(MonoSubmenu),
    Separator,
    SectionLabel { id: ElementId, label: SharedString },
}

impl std::fmt::Debug for MonoMenuEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Item(item) => formatter.debug_tuple("Item").field(item).finish(),
            Self::Submenu(sub) => formatter.debug_tuple("Submenu").field(sub).finish(),
            Self::Separator => formatter.write_str("Separator"),
            Self::SectionLabel { id, .. } => formatter
                .debug_struct("SectionLabel")
                .field("id", id)
                .finish_non_exhaustive(),
        }
    }
}

impl From<MonoPopupMenuItem> for MonoMenuEntry {
    fn from(item: MonoPopupMenuItem) -> Self {
        Self::Item(Box::new(item))
    }
}

impl From<MonoSubmenu> for MonoMenuEntry {
    fn from(submenu: MonoSubmenu) -> Self {
        Self::Submenu(submenu)
    }
}

/// Submenu trigger and child menu definition hosted inside [`MonoMenu`].
pub struct MonoSubmenu {
    label: SharedString,
    icon: Option<IconName>,
    disabled: bool,
    min_w: Pixels,
    max_w: Option<Pixels>,
    max_h: Pixels,
    scrollable: bool,
    check_side: Side,
    items: Vec<MonoMenuEntry>,
}

impl std::fmt::Debug for MonoSubmenu {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoSubmenu")
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

impl MonoSubmenu {
    /// Creates a submenu whose trigger row and accessible menu name use `label`.
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            disabled: false,
            min_w: DEFAULT_SUBMENU_MIN_W,
            max_w: None,
            max_h: DEFAULT_SUBMENU_MAX_H,
            scrollable: true,
            check_side: Side::Right,
            items: Vec::new(),
        }
    }

    pub fn icon(mut self, icon: impl Into<Option<IconName>>) -> Self {
        self.icon = icon.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn min_w(mut self, min_w: Pixels) -> Self {
        self.min_w = min_w;
        self
    }

    pub fn max_w(mut self, max_w: Pixels) -> Self {
        self.max_w = Some(max_w);
        self
    }

    pub fn max_h(mut self, max_h: Pixels) -> Self {
        self.max_h = max_h;
        self
    }

    pub fn scrollable(mut self, scrollable: bool) -> Self {
        self.scrollable = scrollable;
        self
    }

    pub fn check_side(mut self, side: Side) -> Self {
        self.check_side = side;
        self
    }

    pub fn item(mut self, entry: impl Into<MonoMenuEntry>) -> Self {
        self.items.push(entry.into());
        self
    }

    pub fn items(mut self, entries: impl IntoIterator<Item = MonoMenuEntry>) -> Self {
        self.items.extend(entries);
        self
    }

    pub fn separator(mut self) -> Self {
        self.items.push(MonoMenuEntry::Separator);
        self
    }

    pub fn section_label(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        self.items.push(MonoMenuEntry::SectionLabel {
            id: id.into(),
            label: label.into(),
        });
        self
    }

    pub fn submenu(mut self, submenu: MonoSubmenu) -> Self {
        self.items.push(MonoMenuEntry::Submenu(submenu));
        self
    }
}

struct ContextPopupHost {
    popup_id: ElementId,
    position: Point<Pixels>,
    anchor: Anchor,
}

/// Elevated cascading menu backed by `gpui-component`'s [`PopupMenu`].
#[derive(IntoElement)]
pub struct MonoMenu {
    id: ElementId,
    theme: MonoTheme,
    popup: Option<ContextPopupHost>,
    session: Option<u64>,
    min_w: Option<Pixels>,
    max_w: Option<Pixels>,
    max_h: Option<Pixels>,
    scrollable: bool,
    check_side: Side,
    accessibility_label: Option<SharedString>,
    action_context: Option<FocusHandle>,
    auto_focus: bool,
    restore_focus_on_dismiss: bool,
    items: Vec<MonoMenuEntry>,
    on_dismiss: Option<DismissCallback>,
}

impl std::fmt::Debug for MonoMenu {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoMenu")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MonoMenu {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            theme,
            popup: None,
            session: None,
            min_w: None,
            max_w: None,
            max_h: None,
            scrollable: true,
            check_side: Side::Right,
            accessibility_label: None,
            action_context: None,
            auto_focus: true,
            restore_focus_on_dismiss: true,
            items: Vec::new(),
            on_dismiss: None,
        }
    }

    /// Hosts this menu inside a point-anchored [`ContextPopup`] at `position` with
    /// `popup_id` as the outer overlay ID and `self.id` as the inner observed surface ID.
    pub fn context_popup(
        mut self,
        popup_id: impl Into<ElementId>,
        position: Point<Pixels>,
    ) -> Self {
        self.popup = Some(ContextPopupHost {
            popup_id: popup_id.into(),
            position,
            anchor: Anchor::TopLeft,
        });
        self
    }

    /// Logical anchor corner before RTL mirroring when hosted via [`Self::context_popup`].
    pub fn anchor(mut self, anchor: Anchor) -> Self {
        if let Some(popup) = &mut self.popup {
            popup.anchor = anchor;
        }
        self
    }

    /// Monotonically increasing open-session token. Changing it rebuilds the
    /// underlying [`PopupMenu`] so fresh opens never inherit stale selection or
    /// submenu state.
    pub fn session(mut self, session: u64) -> Self {
        self.session = Some(session);
        self
    }

    /// Sets a fixed width (`min_w` and `max_w`) for the menu surface.
    pub fn w(mut self, width: Pixels) -> Self {
        self.min_w = Some(width);
        self.max_w = Some(width);
        self
    }

    pub fn min_w(mut self, min_w: Pixels) -> Self {
        self.min_w = Some(min_w);
        self
    }

    pub fn max_w(mut self, max_w: Pixels) -> Self {
        self.max_w = Some(max_w);
        self
    }

    pub fn max_h(mut self, max_h: Pixels) -> Self {
        self.max_h = Some(max_h);
        self
    }

    pub fn scrollable(mut self, scrollable: bool) -> Self {
        self.scrollable = scrollable;
        self
    }

    pub fn check_side(mut self, side: Side) -> Self {
        self.check_side = side;
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub fn action_context(mut self, handle: FocusHandle) -> Self {
        self.action_context = Some(handle);
        self
    }

    pub fn auto_focus(mut self, auto_focus: bool) -> Self {
        self.auto_focus = auto_focus;
        self
    }

    pub fn restore_focus_on_dismiss(mut self, restore: bool) -> Self {
        self.restore_focus_on_dismiss = restore;
        self
    }

    pub fn on_dismiss(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }

    pub fn item(mut self, entry: impl Into<MonoMenuEntry>) -> Self {
        self.items.push(entry.into());
        self
    }

    pub fn items(mut self, entries: impl IntoIterator<Item = MonoMenuEntry>) -> Self {
        self.items.extend(entries);
        self
    }

    pub fn separator(mut self) -> Self {
        self.items.push(MonoMenuEntry::Separator);
        self
    }

    pub fn section_label(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        self.items.push(MonoMenuEntry::SectionLabel {
            id: id.into(),
            label: label.into(),
        });
        self
    }

    pub fn submenu(mut self, submenu: MonoSubmenu) -> Self {
        self.items.push(MonoMenuEntry::Submenu(submenu));
        self
    }
}

fn viewport_clamped_max_h(requested: Option<Pixels>, window: &Window) -> Pixels {
    let available = (window.viewport_size().height
        - metrics::SPACE_16.to_pixels(window.rem_size()))
    .max(MIN_VIEWPORT_MAX_H);
    requested.map_or(available, |h| h.min(available))
}

fn populate_entries(
    mut menu: PopupMenu,
    entries: Vec<MonoMenuEntry>,
    theme: MonoTheme,
    submenu_focuses: &mut Vec<FocusHandle>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    for entry in entries {
        match entry {
            MonoMenuEntry::Item(item) => {
                menu = menu.item(*item);
            }
            MonoMenuEntry::Separator => {
                menu = menu.separator();
            }
            MonoMenuEntry::SectionLabel { id, label } => {
                menu = menu.item(mono_popup_menu_header(id, label, theme));
            }
            MonoMenuEntry::Submenu(sub) => {
                let label = sub.label.clone();
                let icon = sub.icon;
                let disabled = sub.disabled;
                let sub_entity = build_submenu(sub, theme, submenu_focuses, window, cx);
                submenu_focuses.push(sub_entity.focus_handle(cx));
                let mut trigger = PopupMenuItem::submenu(label, sub_entity).disabled(disabled);
                if let Some(icon) = icon {
                    let color = if disabled { theme.fg_3 } else { theme.fg_2 };
                    trigger = trigger.icon(Icon::new(icon).text_color(color));
                }
                menu = menu.item(trigger);
            }
        }
    }
    menu
}

fn build_submenu(
    spec: MonoSubmenu,
    theme: MonoTheme,
    submenu_focuses: &mut Vec<FocusHandle>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<PopupMenu> {
    let min_w = spec.min_w;
    let max_w = spec.max_w;
    let max_h = viewport_clamped_max_h(Some(spec.max_h), window);
    let scrollable = spec.scrollable;
    let check_side = spec.check_side;
    let items = spec.items;
    let mut nested_focuses = Vec::new();
    let entity = PopupMenu::build(window, cx, |mut menu, window, cx| {
        menu = menu
            .min_w(min_w)
            .max_h(max_h)
            .scrollable(scrollable)
            .check_side(check_side);
        if let Some(max_w) = max_w {
            menu = menu.max_w(max_w);
        }
        populate_entries(menu, items, theme, &mut nested_focuses, window, cx)
    });
    submenu_focuses.extend(nested_focuses);
    entity
}

impl RenderOnce for MonoMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let close_epoch = OverlayLayerRegistry::menu_close_epoch(window, cx);
        let direction = LayoutDirection::global(cx);
        let desired_key = CacheKey {
            session: self.session,
            close_epoch,
            direction,
        };
        let cache = window.use_keyed_state(
            SharedString::from(format!("mono-menu:{:?}", self.id)),
            cx,
            |_, _| MonoMenuCache::default(),
        );

        let cached = {
            let state = cache.read(cx);
            if state.key == Some(desired_key) {
                match (
                    state.menu.clone(),
                    state.on_escape_dismiss.clone(),
                    state.on_close_dismiss.clone(),
                ) {
                    (Some(menu), Some(esc), Some(close)) => Some((menu, esc, close)),
                    _ => None,
                }
            } else {
                None
            }
        };

        let (menu, escape_dismiss, close_dismiss) = if let Some(cached) = cached {
            cached
        } else {
            let previous_focus: Option<WeakFocusHandle> =
                window.focused(cx).map(|handle| handle.downgrade());
            let max_h = viewport_clamped_max_h(self.max_h, window);
            let min_w = self.min_w;
            let max_w = self.max_w;
            let scrollable = self.scrollable;
            let check_side = self.check_side;
            let accessibility_label = self.accessibility_label;
            let action_context = self.action_context;
            let items = self.items;
            let mut submenu_focuses = Vec::new();

            let built = PopupMenu::build(window, cx, |mut menu, window, cx| {
                dismiss_popup_menu_on_modal(window, cx);
                menu = menu
                    .max_h(max_h)
                    .scrollable(scrollable)
                    .check_side(check_side);
                if let Some(min_w) = min_w {
                    menu = menu.min_w(min_w);
                }
                if let Some(max_w) = max_w {
                    menu = menu.max_w(max_w);
                }
                if let Some(label) = accessibility_label {
                    menu = menu.accessibility_label(label);
                }
                if let Some(action_context) = action_context {
                    menu = menu.action_context(action_context);
                }
                populate_entries(menu, items, theme, &mut submenu_focuses, window, cx)
            });

            let dismissed = Rc::new(Cell::new(false));
            let submenu_focuses = Rc::new(submenu_focuses);
            let root_focus = built.focus_handle(cx);
            let cache_weak = cache.downgrade();
            let on_dismiss_shared = self.on_dismiss.clone();
            let restore_focus_enabled = self.restore_focus_on_dismiss;

            let perform_dismiss: Rc<dyn Fn(bool, &mut Window, &mut App)> = Rc::new({
                let dismissed = Rc::clone(&dismissed);
                let submenu_focuses = Rc::clone(&submenu_focuses);
                let previous_focus = previous_focus.clone();
                let root_focus = root_focus.clone();
                move |allow_focus_restore: bool, window: &mut Window, cx: &mut App| {
                    if dismissed.replace(true) {
                        return;
                    }
                    OverlayLayerRegistry::bump_menu_close_epoch(window, cx);
                    if allow_focus_restore
                        && restore_focus_enabled
                        && !OverlayLayerRegistry::has_active_modal(window, cx)
                    {
                        let focus_in_menu = root_focus.contains_focused(window, cx)
                            || submenu_focuses
                                .iter()
                                .any(|handle| handle.contains_focused(window, cx));
                        let focus_moved_away = window.focused(cx).is_some() && !focus_in_menu;
                        if !focus_moved_away
                            && let Some(prev) =
                                previous_focus.as_ref().and_then(WeakFocusHandle::upgrade)
                        {
                            window.focus(&prev, cx);
                        }
                    }
                    if let Some(cb) = &on_dismiss_shared {
                        cb(window, cx);
                    }
                }
            });

            let sub_dismiss = Rc::clone(&perform_dismiss);
            let escape_dismiss: DismissCallback = Rc::new({
                let perform_dismiss = Rc::clone(&perform_dismiss);
                let cache_weak = cache_weak.clone();
                move |window: &mut Window, cx: &mut App| {
                    let _ = cache_weak.update(cx, |state, _| {
                        state.menu = None;
                        state.dismiss_sub = None;
                        state.on_escape_dismiss = None;
                        state.on_close_dismiss = None;
                    });
                    perform_dismiss(true, window, cx);
                }
            });
            let close_dismiss: DismissCallback = Rc::new({
                let perform_dismiss = Rc::clone(&perform_dismiss);
                move |window: &mut Window, cx: &mut App| {
                    let _ = cache_weak.update(cx, |state, _| {
                        state.menu = None;
                        state.dismiss_sub = None;
                        state.on_escape_dismiss = None;
                        state.on_close_dismiss = None;
                    });
                    perform_dismiss(false, window, cx);
                }
            });

            cache.update(cx, |state, cx| {
                state.key = Some(desired_key);
                state.menu = Some(built.clone());
                state.on_escape_dismiss = Some(Rc::clone(&escape_dismiss));
                state.on_close_dismiss = Some(Rc::clone(&close_dismiss));
                state.dismiss_sub = Some(cx.subscribe_in(
                    &built,
                    window,
                    move |state, _, _: &DismissEvent, window, cx| {
                        state.menu = None;
                        state.dismiss_sub = None;
                        state.on_escape_dismiss = None;
                        state.on_close_dismiss = None;
                        sub_dismiss(true, window, cx);
                    },
                ));
            });

            if self.auto_focus {
                window.focus(&root_focus, cx);
            }

            (built, escape_dismiss, close_dismiss)
        };

        if let Some(host) = self.popup {
            ContextPopup::popup_menu(host.popup_id, host.position, menu, theme)
                .surface_id(self.id)
                .anchor(host.anchor)
                .on_cancel(move |window, cx| {
                    escape_dismiss(window, cx);
                })
                .on_close(move |window, cx| {
                    close_dismiss(window, cx);
                })
                .into_any_element()
        } else {
            div()
                .id(self.id)
                .test_support()
                .capture_action(move |_: &Cancel, window, cx| {
                    escape_dismiss(window, cx);
                    cx.stop_propagation();
                })
                .child(menu)
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Render,
        TestAppContext, point, size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::RefCell;

    struct MenuHarness {
        open: bool,
        session: u64,
        theme: MonoTheme,
        anchor: Point<Pixels>,
        trigger_focus: FocusHandle,
        activated: Rc<RefCell<Vec<String>>>,
        dismissed: Rc<Cell<usize>>,
    }

    impl Render for MenuHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            let activated = Rc::clone(&self.activated);
            let dismissed = Rc::clone(&self.dismissed);
            let theme = self.theme;
            let trigger_focus = self.trigger_focus.clone();

            div()
                .id("mono-menu-harness")
                .size_full()
                .child(
                    div()
                        .id("menu-trigger-anchor")
                        .test_support()
                        .track_focus(&trigger_focus)
                        .size(px(32.)),
                )
                .when(self.open, |this| {
                    let act_play = Rc::clone(&activated);
                    let act_flac = Rc::clone(&activated);
                    let act_l3 = Rc::clone(&activated);
                    let act_wl = Rc::clone(&activated);
                    let view_dismiss = view.clone();
                    let dis = Rc::clone(&dismissed);
                    this.child(
                        MonoMenu::new("cascading-menu-surface", theme)
                            .context_popup("cascading-menu-popup", self.anchor)
                            .session(self.session)
                            .w(px(220.))
                            .on_dismiss(move |_, cx| {
                                dis.set(dis.get() + 1);
                                view_dismiss.update(cx, |this, cx| {
                                    this.open = false;
                                    cx.notify();
                                });
                            })
                            .item(
                                MonoPopupMenuItem::new("row-play", "Play", theme)
                                    .icon(IconName::Play)
                                    .on_click(move |_, _, _| {
                                        act_play.borrow_mut().push("play".into());
                                    }),
                            )
                            .item(
                                MonoPopupMenuItem::new("row-disabled", "Disabled", theme)
                                    .disabled(true),
                            )
                            .separator()
                            .submenu(
                                MonoSubmenu::new("Transcode As")
                                    .icon(IconName::RefreshCw)
                                    .section_label("sub-a-head", "Formats")
                                    .item(
                                        MonoPopupMenuItem::new("sub-a-flac", "FLAC", theme)
                                            .on_click(move |_, _, _| {
                                                act_flac.borrow_mut().push("flac".into());
                                            }),
                                    )
                                    .submenu(
                                        MonoSubmenu::new("Lossy Presets").item(
                                            MonoPopupMenuItem::new(
                                                "sub-a-l3-mp3",
                                                "MP3 320",
                                                theme,
                                            )
                                            .on_click(
                                                move |_, _, _| {
                                                    act_l3.borrow_mut().push("mp3-320".into());
                                                },
                                            ),
                                        ),
                                    ),
                            )
                            .submenu(
                                MonoSubmenu::new("Add to Worklist")
                                    .icon(IconName::ListPlus)
                                    .item(
                                        MonoPopupMenuItem::new("sub-b-wl", "Worklist 2", theme)
                                            .on_click(move |_, _, _| {
                                                act_wl.borrow_mut().push("wl2".into());
                                            }),
                                    ),
                            )
                            .submenu(MonoSubmenu::new("Empty Submenu").disabled(true)),
                    )
                })
        }
    }

    fn boot_harness(
        cx: &mut TestAppContext,
        locale: Locale,
        anchor: Point<Pixels>,
    ) -> (
        gpui_kit::AnyWindowHandle,
        Entity<MenuHarness>,
        Rc<RefCell<Vec<String>>>,
        Rc<Cell<usize>>,
    ) {
        let activated = Rc::new(RefCell::new(Vec::new()));
        let dismissed = Rc::new(Cell::new(0));
        let act = Rc::clone(&activated);
        let dis = Rc::clone(&dismissed);
        let theme = cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Light,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
            MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Light, true)
        });
        let (window, view) = crate::test_support::open_test_window(
            cx,
            Some(size(px(900.), px(640.))),
            move |window, cx| {
                let trigger_focus = cx.focus_handle();
                window.focus(&trigger_focus, cx);
                cx.new(|_| MenuHarness {
                    open: true,
                    session: 1,
                    theme,
                    anchor,
                    trigger_focus,
                    activated: act,
                    dismissed: dis,
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
        (window, view, activated, dismissed)
    }

    #[gpui_kit::test]
    fn hover_opens_submenu_and_hovering_sibling_closes_it_immediately(cx: &mut TestAppContext) {
        let (window, _view, _activated, _dismissed) =
            boot_harness(cx, Locale::EnUs, point(px(120.), px(80.)));

        cx.update_window(window, |_, window, cx| {
            let transcode_trigger = window
                .within("cascading-menu-surface")
                .find_by_label("Transcode As")
                .bounds()
                .center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: transcode_trigger,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(window.find("sub-a-flac").visible());

            // Hovering another submenu trigger switches immediately.
            let wl_trigger = window
                .within("cascading-menu-surface")
                .find_by_label("Add to Worklist")
                .bounds()
                .center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: wl_trigger,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(window.try_find("sub-a-flac").is_none());
            assert!(window.find("sub-b-wl").visible());

            // Hovering a regular sibling row closes the open submenu immediately.
            let play_pos = window.find("row-play").bounds().center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: play_pos,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(window.try_find("sub-b-wl").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn recursive_level_three_submenu_clicks_and_dismisses_once(cx: &mut TestAppContext) {
        let (window, view, activated, dismissed) =
            boot_harness(cx, Locale::EnUs, point(px(100.), px(80.)));

        cx.update_window(window, |_, window, cx| {
            let transcode_pos = window
                .within("cascading-menu-surface")
                .find_by_label("Transcode As")
                .bounds()
                .center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: transcode_pos,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(window.find("sub-a-flac").visible());

            let lossy_pos = window
                .within("submenu")
                .find_by_label("Lossy Presets")
                .bounds()
                .center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: lossy_pos,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(window.find("sub-a-l3-mp3").visible());

            window.click("sub-a-l3-mp3", cx);
            window.render_frame(cx);
        })
        .unwrap();

        assert_eq!(*activated.borrow(), vec!["mp3-320".to_owned()]);
        assert_eq!(dismissed.get(), 1);
        assert!(!cx.read(|cx| view.read(cx).open));
    }

    #[gpui_kit::test]
    fn disabled_submenu_does_not_open_and_escape_restores_focus(cx: &mut TestAppContext) {
        let (window, view, _activated, dismissed) =
            boot_harness(cx, Locale::EnUs, point(px(120.), px(80.)));

        cx.update_window(window, |_, window, cx| {
            let empty_sub = window
                .within("cascading-menu-surface")
                .find_by_label("Empty Submenu");
            assert_eq!(empty_sub.disabled(), Some(true));
            assert_eq!(window.find("row-disabled").disabled(), Some(true));

            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find("cascading-menu-surface").is_none());
            assert_eq!(window.find("menu-trigger-anchor").focused(), Some(true));
        })
        .unwrap();

        assert_eq!(dismissed.get(), 1);
        assert!(!cx.read(|cx| view.read(cx).open));
    }

    #[gpui_kit::test]
    fn keyboard_navigation_and_rtl_submenu_flip_work(cx: &mut TestAppContext) {
        let (window, _view, activated, dismissed) =
            boot_harness(cx, Locale::Ar, point(px(720.), px(80.)));

        cx.update_window(window, |_, window, cx| {
            // Down past Play -> Transcode As (Disabled is skipped by PopupMenu).
            window.press("down", cx);
            window.render_frame(cx);
            window.press("down", cx);
            window.render_frame(cx);
            assert!(
                window.find("sub-a-flac").visible(),
                "selecting Transcode As opens its submenu"
            );
            let menu_bounds = window.find("cascading-menu-surface").bounds();
            let sub_bounds = window.find("submenu").bounds();
            assert!(
                sub_bounds.right() <= menu_bounds.left() + px(2.),
                "RTL submenu should open to the left of primary menu ({sub_bounds:?} vs {menu_bounds:?})"
            );

            // In RTL, Left enters the submenu and Enter activates its first item (FLAC).
            window.press("left", cx);
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
        })
        .unwrap();

        assert_eq!(*activated.borrow(), vec!["flac".to_owned()]);
        assert_eq!(dismissed.get(), 1);
    }

    #[gpui_kit::test]
    fn outside_click_and_session_reopen_start_clean(cx: &mut TestAppContext) {
        let (window, view, _activated, dismissed) =
            boot_harness(cx, Locale::EnUs, point(px(120.), px(80.)));

        cx.update_window(window, |_, window, cx| {
            let transcode_pos = window
                .within("cascading-menu-surface")
                .find_by_label("Transcode As")
                .bounds()
                .center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: transcode_pos,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(window.find("sub-a-flac").visible());

            // Click outside in bottom-right corner.
            let outside = point(px(860.), px(600.));
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position: outside,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position: outside,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(window.try_find("cascading-menu-surface").is_none());
        })
        .unwrap();
        assert_eq!(dismissed.get(), 1);

        // Reopen with a new session: no stale submenu should remain open.
        cx.update(|cx| {
            view.update(cx, |this, cx| {
                this.session += 1;
                this.open = true;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("cascading-menu-surface").visible());
            assert!(window.try_find("sub-a-flac").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn mono_menu_items_and_submenu_triggers_share_identical_row_height(cx: &mut TestAppContext) {
        let (window, _, _, _) = boot_harness(cx, Locale::EnUs, point(px(60.), px(60.)));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let rows = window
                .within("cascading-menu-surface")
                .find_all_by_role(gpui_kit::Role::MenuItem);
            let play_h = rows
                .iter()
                .find(|row| row.label() == Some("Play"))
                .expect("Play menu row")
                .bounds()
                .size
                .height;
            let submenu_h = rows
                .iter()
                .find(|row| row.label() == Some("Transcode As"))
                .expect("Transcode As submenu row")
                .bounds()
                .size
                .height;
            assert!(
                (play_h - submenu_h).abs() <= px(0.5),
                "MonoPopupMenuItem ({play_h:?}) and MonoSubmenu ({submenu_h:?}) must share identical row height"
            );
        })
        .unwrap();
    }
}
