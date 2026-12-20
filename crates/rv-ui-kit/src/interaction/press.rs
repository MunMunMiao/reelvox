use gpui_kit::{KeyDownEvent, KeyUpEvent};

/// Keyboard activation contract matching WAI-ARIA role semantics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PressActivationProfile {
    /// `Enter` activates on `KeyDown` (`!is_held`); `Space` holds on `KeyDown` and activates on
    /// `KeyUp` (`Button`, `Switch`, `Tab`, `MenuItem`).
    #[default]
    EnterAndSpace,
    /// `Space` holds on `KeyDown` and activates on `KeyUp`; `Enter` is ignored (`CheckBox`, `RadioButton`).
    SpaceOnly,
}

/// Outcome produced by [`MonoPressState`] transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressActivation {
    /// Event was ignored (wrong key, modifier held, key repeat, or nothing active).
    Ignored,
    /// Visual pressed state changed (`is_active()` reflects the new state).
    StateChanged { active: bool },
    /// Control activated (`Enter` KeyDown, `Space` KeyUp, or pointer release inside bounds).
    Activate,
    /// Pending `Space` or pointer press was cancelled (`Escape`, blur, or pointer release outside).
    Cancelled,
}

/// Normalized pointer + keyboard (`Enter` KeyDown vs `Space` KeyUp) press state machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MonoPressState {
    profile: PressActivationProfile,
    space_pressed: bool,
    pointer_pressed: bool,
    pointer_inside: bool,
    focus_gen: u64,
    space_gen: Option<u64>,
}

impl MonoPressState {
    pub const fn new(profile: PressActivationProfile) -> Self {
        Self {
            profile,
            space_pressed: false,
            pointer_pressed: false,
            pointer_inside: false,
            focus_gen: 0,
            space_gen: None,
        }
    }

    pub const fn enter_and_space() -> Self {
        Self::new(PressActivationProfile::EnterAndSpace)
    }

    pub const fn space_only() -> Self {
        Self::new(PressActivationProfile::SpaceOnly)
    }

    /// Returns `true` while pressed via Space hold or while pointer is held inside bounds.
    pub const fn is_active(&self) -> bool {
        self.space_pressed || (self.pointer_pressed && self.pointer_inside)
    }

    /// Returns `true` while `Space` is currently held down on this control.
    pub const fn is_space_pressed(&self) -> bool {
        self.space_pressed
    }

    /// Handles a `KeyDownEvent` while focused.
    pub fn on_key_down(&mut self, event: &KeyDownEvent) -> PressActivation {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            if self.space_pressed {
                self.space_pressed = false;
                self.space_gen = None;
                return PressActivation::Cancelled;
            }
            return PressActivation::Ignored;
        }
        if event.keystroke.modifiers.modified() {
            return PressActivation::Ignored;
        }
        if key == "enter" {
            return match self.profile {
                PressActivationProfile::EnterAndSpace if !event.is_held => {
                    PressActivation::Activate
                }
                _ => PressActivation::Ignored,
            };
        }
        if key == "space" || key == " " {
            if !event.is_held && !self.space_pressed {
                self.space_pressed = true;
                self.space_gen = Some(self.focus_gen);
                return PressActivation::StateChanged {
                    active: self.is_active(),
                };
            }
            return PressActivation::Ignored;
        }
        PressActivation::Ignored
    }

    /// Handles a `KeyUpEvent`. `currently_focused` guards against releasing `Space` after focus
    /// moved elsewhere.
    pub fn on_key_up(&mut self, event: &KeyUpEvent, currently_focused: bool) -> PressActivation {
        let key = event.keystroke.key.as_str();
        if key != "space" && key != " " {
            return PressActivation::Ignored;
        }
        if !self.space_pressed {
            return PressActivation::Ignored;
        }
        let gen_matches = self.space_gen == Some(self.focus_gen);
        self.space_pressed = false;
        self.space_gen = None;
        if currently_focused && gen_matches && !event.keystroke.modifiers.modified() {
            PressActivation::Activate
        } else {
            PressActivation::Cancelled
        }
    }

    /// Handles left mouse button press inside the control.
    pub fn on_pointer_down(&mut self) -> PressActivation {
        self.pointer_pressed = true;
        self.pointer_inside = true;
        PressActivation::StateChanged {
            active: self.is_active(),
        }
    }

    /// Updates active paint when pointer moves inside or outside bounds while pressed.
    pub fn on_pointer_move(&mut self, inside: bool) -> PressActivation {
        if self.pointer_pressed && self.pointer_inside != inside {
            self.pointer_inside = inside;
            PressActivation::StateChanged {
                active: self.is_active(),
            }
        } else {
            PressActivation::Ignored
        }
    }

    /// Handles left mouse release (`inside == true` activates, `false` cancels).
    pub fn on_pointer_up(&mut self, inside: bool) -> PressActivation {
        if !self.pointer_pressed {
            return PressActivation::Ignored;
        }
        self.pointer_pressed = false;
        self.pointer_inside = false;
        if inside {
            PressActivation::Activate
        } else {
            PressActivation::Cancelled
        }
    }

    /// Cancels an active press on blur / focus loss and advances `focus_gen`.
    pub fn on_blur(&mut self) -> PressActivation {
        self.focus_gen = self.focus_gen.wrapping_add(1);
        self.space_gen = None;
        if self.space_pressed || self.pointer_pressed {
            self.space_pressed = false;
            self.pointer_pressed = false;
            self.pointer_inside = false;
            PressActivation::Cancelled
        } else {
            PressActivation::Ignored
        }
    }

    /// Reconciles `space_pressed` during render when focus changed without an explicit blur hook.
    /// Returns `true` if a held press state was cleared.
    pub fn sync_focused(&mut self, focused: bool) -> bool {
        if !focused && self.space_pressed {
            self.on_blur();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Keystroke, Modifiers};

    use super::*;

    fn key(k: &str) -> Keystroke {
        Keystroke {
            modifiers: Modifiers::default(),
            key: k.to_owned(),
            key_char: (k.chars().count() == 1).then(|| k.to_owned()),
        }
    }

    fn space_key() -> Keystroke {
        Keystroke {
            modifiers: Modifiers::default(),
            key: "space".to_owned(),
            key_char: Some(" ".to_owned()),
        }
    }

    #[test]
    fn mono_press_state_normalizes_enter_space_drag_out_and_blur() {
        let mut btn = MonoPressState::enter_and_space();
        let enter_down = KeyDownEvent {
            keystroke: key("enter"),
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(btn.on_key_down(&enter_down), PressActivation::Activate);
        let enter_held = KeyDownEvent {
            is_held: true,
            ..enter_down.clone()
        };
        assert_eq!(btn.on_key_down(&enter_held), PressActivation::Ignored);

        // Space holds on KeyDown, cancels on Escape or blur, activates on KeyUp when focused.
        let space_down = KeyDownEvent {
            keystroke: space_key(),
            is_held: false,
            prefer_character_input: false,
        };
        let space_up = KeyUpEvent {
            keystroke: space_key(),
        };
        assert_eq!(
            btn.on_key_down(&space_down),
            PressActivation::StateChanged { active: true }
        );
        assert!(btn.is_active());
        assert_eq!(btn.on_key_up(&space_up, true), PressActivation::Activate);
        assert!(!btn.is_active());

        // Blur cancels pending Space hold cleanly.
        assert_eq!(
            btn.on_key_down(&space_down),
            PressActivation::StateChanged { active: true }
        );
        assert_eq!(btn.on_blur(), PressActivation::Cancelled);
        assert_eq!(btn.on_key_up(&space_up, true), PressActivation::Ignored);

        // CheckBox / Radio profile ignores Enter completely.
        let mut checkbox = MonoPressState::space_only();
        assert_eq!(checkbox.on_key_down(&enter_down), PressActivation::Ignored);
        assert_eq!(
            checkbox.on_key_down(&space_down),
            PressActivation::StateChanged { active: true }
        );
        assert_eq!(
            checkbox.on_key_up(&space_up, true),
            PressActivation::Activate
        );

        // Pointer drag-out clears active paint immediately without cancelling press until release.
        assert_eq!(
            btn.on_pointer_down(),
            PressActivation::StateChanged { active: true }
        );
        assert_eq!(
            btn.on_pointer_move(false),
            PressActivation::StateChanged { active: false }
        );
        assert!(!btn.is_active());
        assert_eq!(btn.on_pointer_up(false), PressActivation::Cancelled);
    }
}
