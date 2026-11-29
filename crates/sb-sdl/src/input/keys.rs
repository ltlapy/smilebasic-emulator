//! What keys stand for: the editor's slots, the line editing commands of
//! DIRECT mode and INPUT, the INKEY$ codes of keys that type no text, and
//! the keys of the desktop that the Simple UI leaves alone.

use sb_runtime::runtime::keys;
use sdl3::keyboard::{Keycode, Mod};

/// The keys of the desktop windows and tools, which the Simple UI ignores:
/// the function keys, except F5 without Ctrl, Shift or Alt (the + button).
pub fn desktop_key(key: Keycode, keymod: Mod) -> bool {
    let held = Mod::LCTRLMOD | Mod::RCTRLMOD | Mod::LSHIFTMOD | Mod::RSHIFTMOD;
    match key {
        Keycode::F5 => keymod.intersects(held | Mod::LALTMOD | Mod::RALTMOD),
        Keycode::F1
        | Keycode::F2
        | Keycode::F3
        | Keycode::F4
        | Keycode::F6
        | Keycode::F7
        | Keycode::F8
        | Keycode::F9
        | Keycode::F10
        | Keycode::F11
        | Keycode::F12 => true,
        _ => false,
    }
}

/// The slot that Ctrl and a digit key opens in the editor: Ctrl+1 for PRG0
/// up to Ctrl+6 for PRG5.
pub fn slot_key(key: Keycode) -> Option<usize> {
    [
        Keycode::_1,
        Keycode::_2,
        Keycode::_3,
        Keycode::_4,
        Keycode::_5,
        Keycode::_6,
    ]
    .iter()
    .position(|&k| k == key)
}

/// The line editing command of a key with Shift or Ctrl, for the line
/// typed in DIRECT mode or for INPUT.
pub fn line_command(key: Keycode, shift: bool, ctrl: bool) -> Option<u16> {
    use sb_runtime::editor::line::commands::*;
    Some(match (key, shift, ctrl) {
        (Keycode::Left, true, false) => SELECT_LEFT,
        (Keycode::Right, true, false) => SELECT_RIGHT,
        (Keycode::Home, true, false) => SELECT_HOME,
        (Keycode::End, true, false) => SELECT_END,
        (Keycode::A, _, true) => SELECT_ALL,
        (Keycode::Backspace, _, true) => DELETE_LINE,
        (Keycode::Delete, _, true) => DELETE_TO_END,
        _ => return None,
    })
}

/// The number of F1 to F5, for Ctrl+F1 to F5.
pub fn function_key(key: Keycode) -> Option<usize> {
    Some(match key {
        Keycode::F1 => 1,
        Keycode::F2 => 2,
        Keycode::F3 => 3,
        Keycode::F4 => 4,
        Keycode::F5 => 5,
        _ => return None,
    })
}

/// The INKEY$ code of a key that does not type text.
pub fn special_key(key: Keycode) -> Option<u16> {
    Some(match key {
        Keycode::Escape => keys::ESCAPE,
        Keycode::Tab => keys::TAB,
        Keycode::Backspace => keys::BACKSPACE,
        Keycode::Return | Keycode::KpEnter => keys::ENTER,
        Keycode::Insert => keys::INSERT,
        Keycode::Delete => keys::DELETE,
        Keycode::Home => keys::HOME,
        Keycode::End => keys::END,
        Keycode::PageUp => keys::PAGE_UP,
        Keycode::PageDown => keys::PAGE_DOWN,
        Keycode::Right => keys::RIGHT,
        Keycode::Left => keys::LEFT,
        Keycode::Up => keys::UP,
        Keycode::Down => keys::DOWN,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_ui_leaves_the_desktops_keys_alone() {
        assert!(!desktop_key(Keycode::F5, Mod::NOMOD), "the + button");
        assert!(desktop_key(Keycode::F5, Mod::LSHIFTMOD));
        assert!(desktop_key(Keycode::F5, Mod::RCTRLMOD));
        for key in [
            Keycode::F1,
            Keycode::F4,
            Keycode::F8,
            Keycode::F9,
            Keycode::F12,
        ] {
            assert!(desktop_key(key, Mod::NOMOD), "{key:?}");
        }
        for key in [Keycode::Escape, Keycode::Pause, Keycode::Return, Keycode::A] {
            assert!(!desktop_key(key, Mod::NOMOD), "{key:?}");
        }
    }
}
