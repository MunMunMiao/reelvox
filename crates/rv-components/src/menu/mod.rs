//! Cascading menu and submenu primitive ([`MonoMenu`] / [`MonoSubmenu`] / [`MonoPopupMenu`])
//! built 100% on pure `GPUI + gpui_kit::base::Positioner` (zero `gpui-component`).

mod popup_menu;

use popup_menu::{CancelCallback, MenuBarStepCallback, RootDismissSlot};
pub use popup_menu::{MenuInitialSelection, MonoPopupMenu};

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::base::actions::Cancel;
use gpui_kit::base::{LayoutDirection, Side, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Context, DismissEvent, ElementId, Entity, EntityId, FocusHandle,
    Focusable as _, IntoElement, ParentElement, Pixels, Point, RenderOnce, SharedString,
    Subscription, WeakEntity, WeakFocusHandle, Window, div, px,
};

use super::context_popup::ContextPopup;
use super::menu_row::{MonoPopupMenuItem, mono_popup_menu_header};
use rv_ui_kit::cdk::overlay::OverlayRegistry;
use rv_ui_kit::icon::IconName;
use rv_ui_kit::theme::{MonoTheme, metrics};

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
    menu: Option<Entity<MonoPopupMenu>>,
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

macro_rules! menu_entry_builders {
    () => {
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
    };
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

impl_debug_non_exhaustive!(MonoSubmenu, label);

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

    builder_setters! {
        into icon: Option<IconName>;
        disabled: bool;
        min_w: Pixels;
        opt max_w: Pixels;
        max_h: Pixels;
        scrollable: bool;
        check_side: Side;
    }

    menu_entry_builders!();
}

struct ContextPopupHost {
    popup_id: ElementId,
    position: Point<Pixels>,
    anchor: Anchor,
}

/// Elevated cascading menu backed by pure-GPUI [`MonoPopupMenu`].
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
    initial_selection: Option<MenuInitialSelection>,
    loop_focus: bool,
    close_on_tab: bool,
    items: Vec<MonoMenuEntry>,
    on_dismiss: Option<DismissCallback>,
    on_cancel_dismiss: Option<CancelCallback>,
    on_menubar_step: Option<MenuBarStepCallback>,
}

impl_debug_non_exhaustive!(MonoMenu, id);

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
            initial_selection: None,
            loop_focus: true,
            close_on_tab: false,
            items: Vec::new(),
            on_dismiss: None,
            on_cancel_dismiss: None,
            on_menubar_step: None,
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

    builder_setters! {
        /// Monotonically increasing open-session token. Changing it rebuilds the
        /// underlying [`MonoPopupMenu`] so fresh opens never inherit stale state.
        opt session: u64;
        opt min_w: Pixels;
        opt max_w: Pixels;
        opt max_h: Pixels;
        scrollable: bool;
        check_side: Side;
        opt_into accessibility_label: SharedString;
        opt action_context: FocusHandle;
        auto_focus: bool;
        restore_focus_on_dismiss: bool;
        opt initial_selection: MenuInitialSelection;
        loop_focus: bool;
        close_on_tab: bool;
        opt_rc on_dismiss: (&mut Window, &mut App);
        opt_rc on_cancel_dismiss: (&mut Window, &mut App);
        opt_rc on_menubar_step: (isize, &mut Window, &mut App);
    }

    /// Sets a fixed width (`min_w` and `max_w`) for the menu surface.
    pub fn w(mut self, width: Pixels) -> Self {
        self.min_w = Some(width);
        self.max_w = Some(width);
        self
    }

    menu_entry_builders!();

    /// Materializes this menu builder into a live [`Entity<MonoPopupMenu>`].
    pub fn build_entity(self, window: &mut Window, cx: &mut App) -> Entity<MonoPopupMenu> {
        self.build_entity_with_host(None, window, cx)
    }

    /// Materializes this menu during layout/render before [`AnchoredPopover`](crate::AnchoredPopover) defers prepaint.
    ///
    /// Keeping `window.focus` transfer in Phase 1 prevents `MonoPopupMenu` prepaint from calling
    /// `A11y::set_focus` a second time in the same frame after a focused trigger button prepaints.
    pub fn into_rendered(self, window: &mut Window, cx: &mut App) -> AnyElement {
        RenderOnce::render(self, window, cx).into_any_element()
    }

    fn build_entity_with_host(
        self,
        host_view: Option<EntityId>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<MonoPopupMenu> {
        let theme = self.theme;
        let max_h = viewport_clamped_max_h(self.max_h, window);
        let min_w = self.min_w;
        let max_w = self.max_w;
        let scrollable = self.scrollable;
        let check_side = self.check_side;
        let accessibility_label = self.accessibility_label;
        let action_context = self.action_context;
        let initial_selection = self.initial_selection;
        let loop_focus = self.loop_focus;
        let close_on_tab = self.close_on_tab;
        let on_menubar_step = self.on_menubar_step;
        let on_cancel_dismiss = self.on_cancel_dismiss;
        let items = self.items;
        let surface_id = self.id;
        let root_ancestors: Vec<EntityId> = host_view.into_iter().collect();
        let child_base = root_ancestors.clone();
        let dismiss_slot: RootDismissSlot = Rc::new(RefCell::new(None));
        let slot_for_children = Rc::clone(&dismiss_slot);
        MonoPopupMenu::build_at_depth(
            surface_id,
            theme,
            0,
            None,
            root_ancestors,
            dismiss_slot,
            window,
            cx,
            move |mut menu, window, cx| {
                let parent = cx.entity().downgrade();
                let mut ancestors = child_base;
                ancestors.push(cx.entity_id());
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
                if let Some(initial) = initial_selection {
                    menu = menu.initial_selection(initial);
                }
                menu = menu.loop_focus(loop_focus).close_on_tab(close_on_tab);
                if let Some(step) = on_menubar_step {
                    menu = menu.on_menubar_step(move |delta, window, cx| step(delta, window, cx));
                }
                if let Some(cancel) = on_cancel_dismiss {
                    menu = menu.on_cancel_dismiss(move |window, cx| cancel(window, cx));
                }
                populate_entries(
                    menu,
                    items,
                    theme,
                    0,
                    parent,
                    ancestors,
                    slot_for_children,
                    window,
                    cx,
                )
            },
        )
    }
}

fn viewport_clamped_max_h(requested: Option<Pixels>, window: &Window) -> Pixels {
    let available = (window.viewport_size().height
        - metrics::SPACE_16.to_pixels(window.rem_size()))
    .max(MIN_VIEWPORT_MAX_H);
    requested.map_or(available, |h| h.min(available))
}

#[expect(
    clippy::too_many_arguments,
    reason = "recursive menu tree builder threads ancestor IDs and shared root dismiss slot"
)]
fn populate_entries(
    mut menu: MonoPopupMenu,
    entries: Vec<MonoMenuEntry>,
    theme: MonoTheme,
    depth: usize,
    parent: WeakEntity<MonoPopupMenu>,
    ancestors: Vec<EntityId>,
    dismiss_slot: RootDismissSlot,
    window: &mut Window,
    cx: &mut Context<MonoPopupMenu>,
) -> MonoPopupMenu {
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
                let sub_entity = build_submenu(
                    sub,
                    theme,
                    depth + 1,
                    parent.clone(),
                    ancestors.clone(),
                    Rc::clone(&dismiss_slot),
                    window,
                    cx,
                );
                menu = menu.submenu(label, icon, disabled, sub_entity);
            }
        }
    }
    menu
}

fn build_submenu(
    spec: MonoSubmenu,
    theme: MonoTheme,
    depth: usize,
    parent: WeakEntity<MonoPopupMenu>,
    ancestors: Vec<EntityId>,
    dismiss_slot: RootDismissSlot,
    window: &mut Window,
    cx: &mut App,
) -> Entity<MonoPopupMenu> {
    let min_w = spec.min_w;
    let max_w = spec.max_w;
    let max_h = viewport_clamped_max_h(Some(spec.max_h), window);
    let scrollable = spec.scrollable;
    let check_side = spec.check_side;
    let label = spec.label;
    let items = spec.items;
    let surface_id: ElementId = if depth == 1 {
        "submenu".into()
    } else {
        ("submenu", depth).into()
    };
    let slot_for_children = Rc::clone(&dismiss_slot);
    MonoPopupMenu::build_at_depth(
        surface_id,
        theme,
        depth,
        Some(parent),
        ancestors.clone(),
        dismiss_slot,
        window,
        cx,
        move |mut menu, window, cx| {
            let self_weak = cx.entity().downgrade();
            let mut next_ancestors = ancestors;
            next_ancestors.push(cx.entity_id());
            menu = menu
                .min_w(min_w)
                .max_h(max_h)
                .scrollable(scrollable)
                .check_side(check_side)
                .accessibility_label(label);
            if let Some(max_w) = max_w {
                menu = menu.max_w(max_w);
            }
            populate_entries(
                menu,
                items,
                theme,
                depth,
                self_weak,
                next_ancestors,
                slot_for_children,
                window,
                cx,
            )
        },
    )
}

impl RenderOnce for MonoMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let close_epoch = OverlayRegistry::menu_close_epoch(window, cx);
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

        let popup_host = self.popup;
        let surface_id = self.id.clone();

        let (menu, escape_dismiss, close_dismiss) = if let Some(cached) = cached {
            cached
        } else {
            let previous_focus: Option<WeakFocusHandle> =
                window.focused(cx).map(|handle| handle.downgrade());
            let auto_focus = self.auto_focus;
            let restore_focus_enabled = self.restore_focus_on_dismiss;
            let on_dismiss_shared = self.on_dismiss.clone();
            let menu_for_build = MonoMenu {
                popup: None,
                ..self
            };
            let built =
                menu_for_build.build_entity_with_host(Some(window.current_view()), window, cx);

            let dismissed = Rc::new(Cell::new(false));
            let all_focuses = Rc::new(built.read(cx).all_focus_handles(cx));
            let root_focus = built.focus_handle(cx);
            let cache_weak = cache.downgrade();

            let perform_dismiss: Rc<dyn Fn(bool, &mut Window, &mut App)> = Rc::new({
                let dismissed = Rc::clone(&dismissed);
                let all_focuses = Rc::clone(&all_focuses);
                let previous_focus = previous_focus.clone();
                move |allow_focus_restore: bool, window: &mut Window, cx: &mut App| {
                    if dismissed.replace(true) {
                        return;
                    }
                    OverlayRegistry::bump_menu_close_epoch(window, cx);
                    if allow_focus_restore
                        && restore_focus_enabled
                        && !OverlayRegistry::has_active_modal(window, cx)
                    {
                        let focus_in_menu = all_focuses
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
            let menu_for_esc = built.downgrade();
            let escape_dismiss: DismissCallback = Rc::new({
                let perform_dismiss = Rc::clone(&perform_dismiss);
                let cache_weak = cache_weak.clone();
                move |window: &mut Window, cx: &mut App| {
                    // Close one open submenu level first; only dismiss root when none are open.
                    let closed_child = menu_for_esc
                        .update(cx, |m, cx| m.close_deepest_open_submenu(window, cx))
                        .unwrap_or(false);
                    if closed_child {
                        return;
                    }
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
                let cache_weak = cache_weak.clone();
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
            let root_dismiss: DismissCallback = Rc::new({
                let perform_dismiss = Rc::clone(&perform_dismiss);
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
            built.update(cx, |m, _| {
                m.set_on_root_dismiss(root_dismiss);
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

            if auto_focus {
                window.focus(&root_focus, cx);
            }

            (built, escape_dismiss, close_dismiss)
        };

        if let Some(host) = popup_host {
            ContextPopup::popup_menu(host.popup_id, host.position, menu, theme)
                .anchor(host.anchor)
                .on_cancel(move |window, cx| {
                    escape_dismiss(window, cx);
                })
                .on_close(move |window, cx| {
                    close_dismiss(window, cx);
                })
                .into_any_element()
        } else {
            let wrapper_id = ElementId::Name(SharedString::from(format!("{:?}:host", surface_id)));
            div()
                .id(wrapper_id)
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
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Render,
        TestAppContext, point, size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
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
        reduce_motion: bool,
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
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(reduce_motion);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                locale,
                false,
                UiFontSize::Default,
                cx,
            );
            MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false)
        });
        let (window, view) = rv_ui_kit::test_support::open_test_window(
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
        .expect("initial render");
        (window, view, activated, dismissed)
    }

    #[gpui_kit::test]
    fn hover_intent_waits_100ms_and_sibling_hover_switches_or_closes_immediately(
        cx: &mut TestAppContext,
    ) {
        let (window, _view, _activated, _dismissed) =
            boot_harness(cx, Locale::EnUs, point(px(120.), px(80.)), false);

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
            assert!(
                window.try_find("sub-a-flac").is_none(),
                "before 100ms hover-intent elapses, submenu stays closed"
            );
        })
        .expect("hover trigger");

        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_menu_hover_intent());
        cx.run_until_parked();

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("sub-a-flac").visible());

            // Hovering another submenu trigger while one is open switches immediately (0ms).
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

            // Hovering a regular sibling row closes the open submenu immediately (0ms).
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
        .expect("sibling switch and close");
    }

    #[gpui_kit::test]
    fn recursive_level_three_submenu_clicks_and_escape_closes_one_level_at_a_time(
        cx: &mut TestAppContext,
    ) {
        let (window, view, activated, dismissed) =
            boot_harness(cx, Locale::EnUs, point(px(100.), px(80.)), true);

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

            // First Escape closes only level 3 ("Lossy Presets"), keeping level 2 open!
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find("sub-a-l3-mp3").is_none());
            assert!(window.find("sub-a-flac").visible());

            // Move off to header then re-hover level 3 and click its item.
            let head_pos = window.find("sub-a-head").bounds().center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: head_pos,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: lossy_pos,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            window.click("sub-a-l3-mp3", cx);
            window.render_frame(cx);
        })
        .expect("level 3 submenu click");

        assert_eq!(*activated.borrow(), vec!["mp3-320".to_owned()]);
        assert_eq!(dismissed.get(), 1);
        assert!(!cx.read(|cx| view.read(cx).open));
    }

    #[gpui_kit::test]
    fn disabled_submenu_does_not_open_and_escape_restores_focus(cx: &mut TestAppContext) {
        let (window, view, _activated, dismissed) =
            boot_harness(cx, Locale::EnUs, point(px(120.), px(80.)), true);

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
        .expect("escape restores trigger focus");

        assert_eq!(dismissed.get(), 1);
        assert!(!cx.read(|cx| view.read(cx).open));
    }

    #[gpui_kit::test]
    fn keyboard_navigation_and_rtl_submenu_flip_work(cx: &mut TestAppContext) {
        let (window, _view, activated, dismissed) =
            boot_harness(cx, Locale::Ar, point(px(720.), px(80.)), true);

        cx.update_window(window, |_, window, cx| {
            // Down: Play -> Transcode As (Disabled is skipped).
            window.press("down", cx);
            window.render_frame(cx);
            window.press("down", cx);
            window.render_frame(cx);
            assert!(window.find("sub-a-flac").visible());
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
        .expect("rtl keyboard submenu navigation");

        assert_eq!(*activated.borrow(), vec!["flac".to_owned()]);
        assert_eq!(dismissed.get(), 1);
    }

    #[gpui_kit::test]
    fn outside_click_reopen_row_height_28px_and_symmetric_6px_padding_hold(
        cx: &mut TestAppContext,
    ) {
        let (window, view, _activated, dismissed) =
            boot_harness(cx, Locale::EnUs, point(px(120.), px(80.)), true);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let surface = window.find("cascading-menu-surface").bounds();
            let first_row = window.find("row-play").bounds();
            let last_row = window
                .within("cascading-menu-surface")
                .find_by_label("Empty Submenu")
                .bounds();
            assert_eq!(first_row.size.height, px(28.));
            assert_eq!(last_row.size.height, px(28.));

            // Symmetric 6px top & bottom padding (+ 1px top/bottom border = 7px from outer bounds),
            // proving zero trailing blank space at the bottom of the menu surface.
            let top_inset = first_row.top() - surface.top();
            let bottom_inset = surface.bottom() - last_row.bottom();
            assert!(
                (top_inset - bottom_inset).abs() <= px(0.5),
                "top inset ({top_inset:?}) and bottom inset ({bottom_inset:?}) must be symmetric with zero trailing blank space"
            );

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
        .expect("geometry and outside click");
        assert_eq!(dismissed.get(), 1);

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
        .expect("reopen starts clean");
    }

    #[gpui_kit::test]
    fn safe_polygon_preserves_submenu_during_diagonal_move_and_typeahead_jumps(
        cx: &mut TestAppContext,
    ) {
        let (window, _view, activated, _dismissed) =
            boot_harness(cx, Locale::EnUs, point(px(120.), px(80.)), false);

        cx.update_window(window, |_, window, cx| {
            let transcode_bounds = window
                .within("cascading-menu-surface")
                .find_by_label("Transcode As")
                .bounds();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(
                        transcode_bounds.left() + px(16.),
                        transcode_bounds.center().y,
                    ),
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
        })
        .expect("hover submenu trigger");

        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_menu_hover_intent());
        cx.run_until_parked();

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let wl_bounds = window
                .within("cascading-menu-surface")
                .find_by_label("Add to Worklist")
                .bounds();
            let sub_bounds = window.find("submenu").bounds();
            // Move diagonally toward the right-hand open submenu across the sibling row's right half:
            // SafePolygon keeps Transcode As's submenu open without collapsing onto Add to Worklist!
            let diag_pos = point(
                wl_bounds.right() - px(8.),
                (wl_bounds.top() + px(2.)).min(sub_bounds.bottom() - px(4.)),
            );
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: diag_pos,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(
                window.find("sub-a-flac").visible(),
                "SafePolygon corridor must preserve submenu during diagonal travel"
            );

            // Typing "p" highlights Play ("row-play") via TypeaheadBuffer (clearing SafePolygon) and Enter runs it.
            window.press("p", cx);
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
        })
        .expect("diagonal grace + typeahead");

        assert_eq!(*activated.borrow(), vec!["play".to_owned()]);
    }

    #[gpui_kit::test]
    fn context_menu_transparent_mask_closes_submenu_stack_and_swallows_outside_click(
        cx: &mut TestAppContext,
    ) {
        use crate::MonoButton;
        use gpui_kit::ScrollDelta;

        struct MaskStackHarness {
            open: bool,
            under_clicks: Rc<Cell<usize>>,
            under_hovers: Rc<Cell<usize>>,
            under_scrolls: Rc<Cell<usize>>,
            theme: MonoTheme,
        }

        impl Render for MaskStackHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = self.theme;
                let view = cx.entity();
                let under_clicks = Rc::clone(&self.under_clicks);
                let under_hovers = Rc::clone(&self.under_hovers);
                let under_scrolls = Rc::clone(&self.under_scrolls);
                div()
                    .id("menu-mask-root")
                    .test_support()
                    .size_full()
                    .relative()
                    .on_scroll(move |_, _, _| {
                        under_scrolls.set(under_scrolls.get() + 1);
                    })
                    .child(
                        div()
                            .id("menu-under-hover-probe")
                            .absolute()
                            .top(px(280.))
                            .left(px(360.))
                            .on_hover(move |hovered, _, _| {
                                if *hovered {
                                    under_hovers.set(under_hovers.get() + 1);
                                }
                            })
                            .child(
                                MonoButton::new("menu-under-btn", "Behind")
                                    .build(&theme, cx)
                                    .on_click(move |_, _, _| {
                                        under_clicks.set(under_clicks.get() + 1);
                                    }),
                            ),
                    )
                    .when(self.open, |this| {
                        this.child(
                            MonoMenu::new("mask-menu-surface", theme)
                                .context_popup("mask-menu-popup", point(px(20.), px(20.)))
                                .session(1)
                                .w(px(180.))
                                .submenu(MonoSubmenu::new("Sub").item(MonoPopupMenuItem::new(
                                    "mask-sub-item",
                                    "Nested",
                                    theme,
                                )))
                                .on_dismiss(move |_, cx| {
                                    view.update(cx, |this, cx| {
                                        this.open = false;
                                        cx.notify();
                                    });
                                }),
                        )
                    })
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let under_clicks = Rc::new(Cell::new(0));
        let under_hovers = Rc::new(Cell::new(0));
        let under_scrolls = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(360.))),
            |_, cx| {
                let under_clicks = Rc::clone(&under_clicks);
                let under_hovers = Rc::clone(&under_hovers);
                let under_scrolls = Rc::clone(&under_scrolls);
                cx.new(|_| MaskStackHarness {
                    open: true,
                    under_clicks,
                    under_hovers,
                    under_scrolls,
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let sub_row = window
                .within("mask-menu-surface")
                .find_by_label("Sub")
                .bounds();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: sub_row.center(),
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_menu_hover_intent());
        cx.run_until_parked();

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("mask-sub-item").visible());

            let under_pos = window.find("menu-under-btn").bounds().center();
            window.hover("menu-under-btn", cx);
            window.scroll("menu-under-btn", ScrollDelta::Lines(point(0.0, -3.0)), cx);
            window.render_frame(cx);
            assert_eq!(under_hovers.get(), 0);
            assert_eq!(under_scrolls.get(), 0);

            window.click_at("menu-mask-root", under_pos, cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).open);
            assert!(window.try_find("mask-menu-surface").is_none());
            assert!(window.try_find("mask-sub-item").is_none());
            assert_eq!(under_clicks.get(), 0);
        })
        .unwrap();
    }
}
