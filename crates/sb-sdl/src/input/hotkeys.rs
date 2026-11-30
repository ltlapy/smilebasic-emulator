//! The Simple UI's hotkeys on the controller: Select with A opens the
//! pause menu, Select with Start quits.

/// The purpose of a press of Start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// With Select held and the Simple UI on: quit the emulator, the same
    /// as the frontends of such handhelds do.
    Quit,
    /// The + button, as usual.
    Plus,
}

/// The state that the Simple UI's hotkeys remember. Whether Select is held
/// comes from the one place that tracks it, the `Select` of the right-stick
/// mouse.
#[derive(Debug, Default)]
pub struct Hotkeys {
    /// The Start held now was pressed with Select, so its release is not a
    /// release of the + button.
    select_start: bool,
}

impl Hotkeys {
    /// A was pressed. Returns true when, with Select held and the Simple UI
    /// on, it opens or closes the pause menu and is not a press of A.
    pub fn a_down(&self, simple_ui: bool, select: bool) -> bool {
        simple_ui && select
    }

    /// Start was pressed.
    pub fn start_down(&mut self, simple_ui: bool, select: bool) -> Start {
        if simple_ui && select {
            self.select_start = true;
            Start::Quit
        } else {
            Start::Plus
        }
    }

    /// Start was released. Returns false when that Start was pressed with
    /// Select, so that its release does not act as a release of the +
    /// button.
    pub fn start_up(&mut self) -> bool {
        !std::mem::take(&mut self.select_start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_and_a_open_the_menu_select_and_start_quit_and_start_alone_is_plus() {
        let mut keys = Hotkeys::default();
        assert!(!keys.a_down(true, false));
        assert_eq!(keys.start_down(true, false), Start::Plus);
        assert!(keys.start_up(), "its release is the + button's");
        assert!(keys.a_down(true, true));
        assert_eq!(keys.start_down(true, true), Start::Quit);
        // Its release is not a release of the + button, even when Select
        // is released first.
        assert!(!keys.start_up());
        assert!(!keys.a_down(true, false));
        assert_eq!(keys.start_down(true, false), Start::Plus);
        assert!(keys.start_up());
        // On the desktop, Select changes nothing.
        assert!(!keys.a_down(false, true));
        assert_eq!(keys.start_down(false, true), Start::Plus);
        assert!(keys.start_up());
    }
}
