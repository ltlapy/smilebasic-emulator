//! Typing a held keyboard key again while it is held.

use super::Runtime;

use crate::input::{State, key_held, types_when_blocked};

impl Runtime {
    /// Types `code` for the keyboard key that
    /// [`crate::input::Input::key_down`] last reported as pressed, which
    /// types it again while it is held.
    pub fn type_held(&mut self, code: u16) {
        self.key_press(code);
        self.input.key_code(code);
    }

    /// Types again what the held keyboard key typed, once per frame before
    /// the frame's keys go to the program, DIRECT mode or the editor. The
    /// text is made again from the modifiers held now. `beside` is the other
    /// interpreter's input, which has the keys while it has the focus;
    /// `editor`: the editor has the keys.
    pub(crate) fn repeat_held_key(&mut self, beside: Option<&State>, editor: bool) {
        let r = &mut self.input.key_repeat;
        let usage = r.usage;
        if usage == 0 {
            return;
        }
        // The key types only where it was pressed: the editor taking the
        // keys or giving them up stops it.
        let same_place = *r.editor.get_or_insert(editor) == editor;
        let (keys, blocked) = if editor {
            let held = &self.input.editor_held;
            (held.keys, held.keys_type_nothing())
        } else {
            let live = &self.input.live;
            let keys = match beside {
                Some(s) => std::array::from_fn(|i| live.keys[i] | s.keys[i]),
                None => live.keys,
            };
            let blocked = live.keys_type_nothing() || beside.is_some_and(State::keys_type_nothing);
            (keys, blocked)
        };
        // A DIALOG takes no repeats, and the key stops repeating.
        let held = key_held(&keys, usage) && same_place;
        let held = held && self.dialog.is_none() && !self.dialog_beside;
        if !self.input.repeat_due(held, &keys) {
            return;
        }
        let r = &self.input.key_repeat;
        match r.text {
            Some(text) => {
                let code = text.code(&keys);
                if code != 0 && !blocked {
                    self.key_press(code);
                }
            }
            // Allocated only on the frames that repeat.
            None => {
                for code in r.codes.clone() {
                    if !blocked || types_when_blocked(code) {
                        self.key_press(code);
                    }
                }
            }
        }
    }
}
