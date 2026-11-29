//! Typing from the keyboard, as SmileBASIC 4 types: its own Caps Lock,
//! repeats counted in the machine's frames, and its characters for Alt.

use sb_runtime::commands::input::{KeyText, State, alt_key_code, types_when_blocked};
use sdl3::keyboard::{Mod, Scancode};

/// The last key press, for the text that follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    /// Nothing, or a key that typed its code itself: text after it comes
    /// from an input method, or comes with no key.
    None,
    /// A key whose text comes next, and whether Shift was held.
    Typing { shift: bool },
    /// The computer's key repeat, or a key that types no text.
    Repeat,
    /// A key that typed what Alt gives with it, or nothing: none of the
    /// computer's text for it is typed, in any script.
    Alt,
}

/// The character a key gives on the computer's layout with these
/// modifiers, if it gives one.
type Layout = fn(Scancode, Mod) -> Option<char>;

/// The computer's layout, as SDL has it.
fn computer_layout(key: Scancode, keymod: Mod) -> Option<char> {
    use sdl3::sys::keycode::{SDL_Keymod, SDLK_SCANCODE_MASK};
    use sdl3::sys::scancode::SDL_Scancode;
    // SAFETY: SDL_GetKeyFromScancode only reads SDL's keymap, which events
    // change on this same thread, and before SDL is set up it uses its
    // default one.
    let code = unsafe {
        sdl3::sys::keyboard::SDL_GetKeyFromScancode(
            SDL_Scancode(key as i32),
            SDL_Keymod(keymod.bits()),
            false,
        )
    };
    // Key codes with the mask bit are keys without a character.
    (code.0 & SDLK_SCANCODE_MASK.0 == 0)
        .then(|| char::from_u32(code.0))
        .flatten()
        .filter(|c| !c.is_control())
}

/// Whether the key with this scancode is down among `keys`, by USB usage ID.
fn among(keys: &[u64; 4], key: Scancode) -> bool {
    u8::try_from(key as i32)
        .is_ok_and(|usage| keys[usize::from(usage / 64)] >> (usage % 64) & 1 != 0)
}

/// A character the runtime types itself as a key repeats: ASCII. Characters
/// outside it come with the computer's own repeats.
fn ascii(c: Option<char>) -> u16 {
    c.filter(|c| c.is_ascii()).map_or(0, |c| c as u16)
}

/// Typing from the keyboard for programs, DIRECT mode and the editor, as on
/// SmileBASIC 4: with its own Caps Lock, with repeats counted in the
/// machine's frames rather than by the computer's key repeat, and with its
/// own characters for Alt.
#[derive(Debug)]
pub struct Typing {
    /// SmileBASIC 4's Caps Lock, which is on at start, the same for
    /// programs, DIRECT mode and the editor. The Caps Lock key toggles it
    /// regardless of where it is pressed, so it stays in step with the
    /// computer's Caps Lock unless that was on when the emulator started or
    /// was toggled in another program's window.
    caps_lock: bool,
    last: Last,
    /// Keys type no text, as [`State::keys_type_nothing`] says about the
    /// last frame's controls.
    blocked: bool,
    /// The keyboard keys held on the last frame, by USB usage ID.
    held: [u64; 4],
    /// Letters type as on SmileBASIC 4 (the setting for capitals without
    /// Shift); otherwise they keep the case the computer gave them.
    pub upper_case: bool,
    /// The key last pressed.
    pressed: Option<Scancode>,
    /// The text it types with the modifiers held, when the computer's text
    /// for it is still to come.
    text: Option<KeyText>,
    layout: Layout,
}

impl Default for Typing {
    fn default() -> Self {
        Typing::with_layout(computer_layout)
    }
}

impl Typing {
    /// Typing by the characters `layout` gives.
    pub fn with_layout(layout: Layout) -> Self {
        Typing {
            caps_lock: true,
            last: Last::None,
            blocked: false,
            held: [0; 4],
            upper_case: true,
            pressed: None,
            text: None,
            layout,
        }
    }

    /// Takes the controls held this frame, for the keys pressed next.
    pub fn hold(&mut self, held: &State) {
        self.blocked = held.keys_type_nothing();
        self.held = held.keys;
    }

    /// Called for every key pressed on the emulator's windows, before
    /// anything else takes it. A key that does not type, such as a
    /// shortcut, stops the key held before from repeating.
    pub fn any_key_down(
        &mut self,
        rt: &mut sb_runtime::Runtime,
        scancode: Option<Scancode>,
        repeat: bool,
    ) {
        self.last = Last::None;
        self.pressed = scancode;
        self.text = None;
        if repeat {
            return;
        }
        if scancode == Some(Scancode::CapsLock) {
            self.caps_lock ^= true;
        }
        let usage = scancode.and_then(|s| u8::try_from(s as i32).ok());
        rt.input.key_down(usage.unwrap_or(0));
    }

    /// Returns the text that `key` types with the modifiers held: Shift and
    /// SmileBASIC 4's Caps Lock, or Alt, which types SmileBASIC 4's own
    /// characters, or, with Right Alt on a layout where it is AltGr, the
    /// layout's characters.
    fn key_text(&self, key: Scancode, keymod: Mod) -> KeyText {
        let usage = u8::try_from(key as i32).unwrap_or(0);
        let alt = alt_key_code(usage).unwrap_or(0);
        let mut text = KeyText {
            alt,
            right_alt: alt,
            ..KeyText::default()
        };
        let layout = self.layout;
        let plain = layout(key, Mod::NOMOD);
        if let Some(c) = plain.filter(char::is_ascii_alphabetic)
            && self.upper_case
        {
            let (upper, lower) = (c.to_ascii_uppercase(), c.to_ascii_lowercase());
            let (plain, shift) = if self.caps_lock {
                (upper, lower)
            } else {
                (lower, upper)
            };
            (text.plain, text.shift) = (plain as u16, shift as u16);
        } else {
            let caps = keymod & Mod::CAPSMOD;
            text.plain = ascii(layout(key, caps));
            text.shift = ascii(layout(key, caps | Mod::LSHIFTMOD));
        }
        if let Some(c) = self.alt_gr(key) {
            text.right_alt = ascii(Some(c));
        }
        text
    }

    /// The character Right Alt gives with `key` on a layout where it is
    /// AltGr, if it gives one.
    fn alt_gr(&self, key: Scancode) -> Option<char> {
        let plain = (self.layout)(key, Mod::NOMOD);
        [Mod::MODEMOD, Mod::RALTMOD]
            .into_iter()
            .filter_map(|m| (self.layout)(key, m))
            .find(|&c| Some(c) != plain)
    }

    /// Whether Alt held now makes `key` type SmileBASIC 4's own character,
    /// or nothing: Left Alt does, and Right Alt unless it is AltGr for the
    /// key on the computer's layout.
    fn alt_table(&self, key: Option<Scancode>, keymod: Mod) -> bool {
        let left = keymod.contains(Mod::LALTMOD) || among(&self.held, Scancode::LAlt);
        let right =
            keymod.intersects(Mod::RALTMOD | Mod::MODEMOD) || among(&self.held, Scancode::RAlt);
        left || right && key.is_none_or(|key| self.alt_gr(key).is_none())
    }

    /// A press of a key that types, after [`Typing::any_key_down`]; `code`
    /// is what it types itself, such as Enter or an arrow, if it types no
    /// text. The computer's repeats type nothing: the runtime repeats the
    /// press.
    pub fn key_down(
        &mut self,
        rt: &mut sb_runtime::Runtime,
        keymod: Mod,
        repeat: bool,
        code: Option<u16>,
    ) {
        let alt = code.is_none() && self.alt_table(self.pressed, keymod);
        if repeat {
            self.last = if alt { Last::Alt } else { Last::Repeat };
            return;
        }
        // Ctrl as SDL reports it too, for a key pressed in the same frame
        // as Ctrl.
        let blocked = self.blocked || keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD);
        if let Some(code) = code {
            // Still held after Ctrl, L or R is released, it repeats like a
            // letter. UNVERIFIED: that it does.
            match !blocked || types_when_blocked(code) {
                true => rt.type_held(code),
                false => rt.input.key_code(code),
            }
            return;
        }
        let text = self.pressed.map(|key| self.key_text(key, keymod));
        if let Some(text) = text {
            rt.input.key_text(text);
        }
        if alt {
            self.last = Last::Alt;
            if let Some(code) = text.map(|t| t.alt).filter(|&c| c != 0)
                && !blocked
            {
                rt.type_held(code);
            }
        } else if blocked {
            self.last = Last::Repeat;
        } else {
            self.last = Last::Typing {
                shift: keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD),
            };
            // A key the layout gives no character for, such as one on the
            // keypad, repeats what the computer types for it.
            self.text = text.filter(|t| t.plain == 0 && t.shift == 0);
        }
    }

    /// Text the computer typed.
    ///
    /// Text outside ASCII, from an input method or a layout of another
    /// script, types once as the computer gives it, its repeats included,
    /// because the key it came from is not known.
    pub fn text(&mut self, rt: &mut sb_runtime::Runtime, text: &str) {
        if self.last == Last::Alt {
            return;
        }
        for c in text.chars() {
            if !c.is_ascii() {
                // SmileBASIC strings hold only the Basic Multilingual Plane.
                if let Ok(code) = u16::try_from(u32::from(c)) {
                    rt.key_press(code);
                }
                continue;
            }
            let typed = match self.last {
                Last::Repeat | Last::Alt => continue,
                Last::Typing { shift } if self.upper_case => self.letter_case(c, shift),
                Last::Typing { .. } => c,
                Last::None if self.upper_case => {
                    rt.key_press(swap_case(c) as u16);
                    continue;
                }
                Last::None => {
                    rt.key_press(c as u16);
                    continue;
                }
            };
            rt.type_held(typed as u16);
            if let Some(mut text) = self.text.take() {
                (text.plain, text.shift) = (typed as u16, typed as u16);
                rt.input.key_text(text);
            }
        }
    }

    /// A letter as SmileBASIC 4 types it: upper case with Caps Lock on,
    /// Shift swapping the case, regardless of the case the computer typed.
    fn letter_case(&self, c: char, shift: bool) -> char {
        if self.caps_lock != shift {
            c.to_ascii_uppercase()
        } else {
            c.to_ascii_lowercase()
        }
    }
}

/// Swaps the case of ASCII letters, for text that comes with no key.
fn swap_case(c: char) -> char {
    if c.is_ascii_lowercase() {
        c.to_ascii_uppercase()
    } else {
        c.to_ascii_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::controls::modifiers;
    use crate::input::controls::tests::holding;
    use sdl3::keyboard::Mod;

    /// Everything INKEY$ has in the next frame, as hex codes.
    fn inkey(rt: &mut sb_runtime::Runtime) -> String {
        use sb_core::vm::{Status, Vm};
        rt.begin_frame();
        let source = "REPEAT:K$=INKEY$():IF K$!=\"\" THEN ?HEX$(ASC(K$));\" \";\nUNTIL K$==\"\"";
        let mut vm = Vm::new(sb_core::compile(source, rt).unwrap());
        while vm.run(rt, 100_000).unwrap() != Status::Ended {}
        let console = &rt.text[4];
        let codes: Vec<u16> = (0..console.size().0)
            .map(|x| console.cell(x, 0).code)
            .take_while(|&c| c != 0)
            .collect();
        String::from_utf16(&codes).unwrap().trim_end().to_string()
    }

    fn runtime() -> sb_runtime::Runtime {
        sb_runtime::Runtime::for_tests(sb_runtime::font::Font::blank())
    }

    /// Part of a US layout, the same on every computer the tests run on.
    fn us_layout(key: Scancode, keymod: Mod) -> Option<char> {
        let shift = keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD);
        let caps = keymod.contains(Mod::CAPSMOD);
        let usage = key as i32;
        let n = |first: i32| (usage - first) as u8;
        Some(match usage {
            4..=29 if shift != caps => (b'A' + n(4)) as char,
            4..=29 => (b'a' + n(4)) as char,
            30..=38 if shift => b"!@#$%^&*("[usize::from(n(30))] as char,
            30..=38 => (b'1' + n(30)) as char,
            39 if shift => ')',
            39 => '0',
            44 => ' ',
            56 if shift => '?',
            56 => '/',
            _ => return None,
        })
    }

    /// A layout where Right Alt is AltGr: with Q it gives "@", like German
    /// layouts, and with E "€".
    fn alt_gr_layout(key: Scancode, keymod: Mod) -> Option<char> {
        match key {
            Scancode::Q if keymod.contains(Mod::MODEMOD) => Some('@'),
            Scancode::E if keymod.contains(Mod::MODEMOD) => Some('€'),
            _ => us_layout(key, keymod),
        }
    }

    fn typing() -> Typing {
        Typing::with_layout(us_layout)
    }

    /// Presses `key` with `keymod` held and types `text` for it, the same as
    /// the frontend does.
    fn type_key(
        keys: &mut Typing,
        rt: &mut sb_runtime::Runtime,
        key: Scancode,
        keymod: Mod,
        text: &str,
        upper: bool,
    ) {
        keys.any_key_down(rt, Some(key), false);
        keys.key_down(rt, keymod, false, None);
        keys.upper_case = upper;
        keys.text(rt, text);
    }

    /// Returns what INKEY$ gets from [`type_key`].
    fn press(keys: &mut Typing, key: Scancode, keymod: Mod, text: &str, upper: bool) -> String {
        let mut rt = runtime();
        type_key(keys, &mut rt, key, keymod, text, upper);
        inkey(&mut rt)
    }

    fn caps_lock(keys: &mut Typing, repeat: bool) {
        keys.any_key_down(&mut runtime(), Some(Scancode::CapsLock), repeat);
    }

    /// TEST68: A types "A" and Shift+A "a", because SmileBASIC 4's Caps Lock
    /// starts on. Caps Lock swaps both, regardless of the case the computer's
    /// own Caps Lock typed them in.
    #[test]
    fn letters_follow_smilebasic_4s_own_caps_lock() {
        let mut keys = typing();
        let shift = Mod::LSHIFTMOD;
        assert_eq!(press(&mut keys, Scancode::A, Mod::NOMOD, "a", true), "41");
        assert_eq!(press(&mut keys, Scancode::A, shift, "A", true), "61");
        // G, K and S, as TEST68 typed them.
        let gks: Vec<String> = [(Scancode::G, "g"), (Scancode::K, "k"), (Scancode::S, "s")]
            .map(|(key, text)| press(&mut keys, key, Mod::NOMOD, text, true))
            .into();
        assert_eq!(gks, ["47", "4B", "53"]);
        caps_lock(&mut keys, false);
        // The computer's Caps Lock turned on with it, and typed "A".
        assert_eq!(press(&mut keys, Scancode::A, Mod::CAPSMOD, "A", true), "61");
        assert_eq!(press(&mut keys, Scancode::A, shift, "a", true), "41");
        // A repeat of Caps Lock toggles nothing.
        caps_lock(&mut keys, true);
        assert_eq!(press(&mut keys, Scancode::A, Mod::NOMOD, "a", true), "61");
    }

    /// TEST69K: 1, Shift+1 and / type the same with Caps Lock on or off.
    #[test]
    fn caps_lock_leaves_digits_and_symbols_alone() {
        let mut keys = typing();
        for _ in 0..2 {
            assert_eq!(press(&mut keys, Scancode::_1, Mod::NOMOD, "1", true), "31");
            assert_eq!(
                press(&mut keys, Scancode::_1, Mod::LSHIFTMOD, "!", true),
                "21"
            );
            assert_eq!(
                press(&mut keys, Scancode::Slash, Mod::NOMOD, "/", true),
                "2F"
            );
            caps_lock(&mut keys, false);
        }
    }

    /// With "Type capitals without Shift" off, letters keep the computer's
    /// case.
    #[test]
    fn the_setting_off_types_as_the_computer_does() {
        let mut keys = typing();
        assert_eq!(press(&mut keys, Scancode::A, Mod::NOMOD, "a", false), "61");
        assert_eq!(
            press(&mut keys, Scancode::A, Mod::LSHIFTMOD, "A", false),
            "41"
        );
    }

    /// The runtime repeats a held key in frames, so the computer's repeats
    /// type nothing, but text outside ASCII, which an input method may
    /// send, is still typed.
    #[test]
    fn the_computers_repeats_type_nothing() {
        let mut keys = typing();
        let mut rt = runtime();
        keys.any_key_down(&mut rt, Some(Scancode::A), true);
        keys.key_down(&mut rt, Mod::NOMOD, true, None);
        keys.text(&mut rt, "a");
        keys.text(&mut rt, "\u{AC00}");
        keys.any_key_down(&mut rt, Some(Scancode::Return), true);
        keys.key_down(&mut rt, Mod::NOMOD, true, Some(13));
        assert_eq!(inkey(&mut rt), "AC00");
    }

    #[test]
    fn keys_that_type_no_text_type_their_code() {
        let mut keys = typing();
        let mut rt = runtime();
        keys.any_key_down(&mut rt, Some(Scancode::Return), false);
        let code = sb_runtime::runtime::keys::ENTER;
        keys.key_down(&mut rt, Mod::NOMOD, false, Some(code));
        assert_eq!(inkey(&mut rt), "D");
    }

    /// Returns what INKEY$ gets from a key that types its own `code`.
    fn press_code(keys: &mut Typing, key: Scancode, keymod: Mod, code: u16) -> String {
        let mut rt = runtime();
        keys.any_key_down(&mut rt, Some(key), false);
        keys.key_down(&mut rt, keymod, false, Some(code));
        inkey(&mut rt)
    }

    /// Letters typed while the controller's L and R are held type nothing,
    /// nor do they with L or R alone or with Right Ctrl. Of the keys that
    /// type their own code, Enter, Backspace, Tab, Delete and Esc type
    /// nothing then either, while the arrow keys, Home and End still type.
    #[test]
    fn keys_type_nothing_with_l_or_r_or_ctrl_held() {
        use sb_runtime::runtime::keys::{BACKSPACE, DELETE, END, ENTER, ESCAPE, HOME, LEFT, TAB};
        let mut keys = typing();
        keys.hold(&holding(0b11 << 8));
        assert_eq!(press(&mut keys, Scancode::A, Mod::NOMOD, "a", true), "");
        // L, R, and Left Ctrl.
        let held = [
            (holding(1 << 8), Mod::NOMOD),
            (holding(1 << 9), Mod::NOMOD),
            (State::default(), Mod::LCTRLMOD),
        ];
        for (held, keymod) in held {
            keys.hold(&held);
            assert_eq!(press_code(&mut keys, Scancode::Return, keymod, ENTER), "");
            assert_eq!(
                press_code(&mut keys, Scancode::Backspace, keymod, BACKSPACE),
                ""
            );
            assert_eq!(press_code(&mut keys, Scancode::Left, keymod, LEFT), "1D");
            let silent = [
                (Scancode::Tab, TAB),
                (Scancode::Delete, DELETE),
                (Scancode::Escape, ESCAPE),
            ];
            for (key, code) in silent {
                assert_eq!(press_code(&mut keys, key, keymod, code), "");
            }
            assert_eq!(press_code(&mut keys, Scancode::Home, keymod, HOME), "2");
            assert_eq!(press_code(&mut keys, Scancode::End, keymod, END), "3");
        }
        keys.hold(&State::default());
        assert_eq!(
            press_code(&mut keys, Scancode::Return, Mod::NOMOD, ENTER),
            "D"
        );
        // L alone or R alone, which count as Ctrl.
        keys.hold(&holding(1 << 8));
        assert_eq!(press(&mut keys, Scancode::A, Mod::NOMOD, "a", true), "");
        keys.hold(&holding(1 << 9));
        assert_eq!(press(&mut keys, Scancode::A, Mod::NOMOD, "a", true), "");
        // ZL and ZR do not.
        keys.hold(&holding(0b11 << 10));
        assert_eq!(press(&mut keys, Scancode::A, Mod::NOMOD, "a", true), "41");
        // Right Ctrl, whether SDL has it as Ctrl or, on a Korean layout,
        // as Hanja.
        let ctrl = State {
            modifiers: 1 << 2,
            ..State::default()
        };
        keys.hold(&ctrl);
        assert_eq!(press(&mut keys, Scancode::A, Mod::NOMOD, "a", true), "");
        keys.hold(&State::default());
        assert_eq!(press(&mut keys, Scancode::A, Mod::RCTRLMOD, "a", true), "");
        assert_eq!(press(&mut keys, Scancode::A, Mod::NOMOD, "a", true), "41");
    }

    /// A machine in DIRECT mode, or in the editor with `editing`.
    fn machine(editing: bool) -> sb_runtime::machine::Machine {
        let mut m = sb_runtime::machine::Machine::new(runtime());
        m.boot();
        if editing {
            m.toggle_editor();
        }
        m.frame();
        m
    }

    /// The console's last row with text.
    fn last_row(m: &sb_runtime::machine::Machine) -> Option<String> {
        let console = &m.rt.text[4];
        let (w, h) = console.size();
        (0..h).rev().find_map(|y| {
            let codes: Vec<u16> = (0..w)
                .map(|x| console.cell(x, y).code)
                .take_while(|&c| c != 0)
                .collect();
            (!codes.is_empty()).then(|| String::from_utf16(&codes).unwrap())
        })
    }

    /// The editor and DIRECT mode type letters by the same Caps Lock as
    /// programs, which the Caps Lock key toggles regardless of where it is
    /// pressed.
    #[test]
    fn the_editor_and_the_prompt_type_by_smilebasic_4s_caps_lock() {
        let mut keys = typing();
        let shift = Mod::LSHIFTMOD;
        let mut m = machine(true);
        type_key(&mut keys, &mut m.rt, Scancode::A, Mod::NOMOD, "a", true);
        type_key(&mut keys, &mut m.rt, Scancode::B, shift, "B", true);
        caps_lock(&mut keys, false);
        // The computer's Caps Lock turned on with it.
        type_key(&mut keys, &mut m.rt, Scancode::C, Mod::CAPSMOD, "C", true);
        type_key(&mut keys, &mut m.rt, Scancode::D, shift, "d", true);
        m.frame();
        assert_eq!(m.editor().text(), "AbcD");

        // Caps Lock is off now in DIRECT mode too.
        let mut m = machine(false);
        type_key(&mut keys, &mut m.rt, Scancode::A, Mod::CAPSMOD, "A", true);
        type_key(&mut keys, &mut m.rt, Scancode::B, shift, "b", true);
        m.frame();
        assert_eq!(last_row(&m).as_deref(), Some("aB"));
    }

    /// With "Type capitals without Shift" off, the editor and DIRECT mode
    /// keep the computer's case, the same as programs do.
    #[test]
    fn the_editor_with_the_setting_off_types_as_the_computer_does() {
        let mut keys = typing();
        for editing in [true, false] {
            let mut m = machine(editing);
            type_key(&mut keys, &mut m.rt, Scancode::A, Mod::NOMOD, "a", false);
            type_key(
                &mut keys,
                &mut m.rt,
                Scancode::B,
                Mod::LSHIFTMOD,
                "B",
                false,
            );
            m.frame();
            let typed = match editing {
                true => m.editor().text(),
                false => last_row(&m).unwrap_or_default(),
            };
            assert_eq!(typed, "aB");
        }
    }

    /// TEST68: Han/Eng reads as usage 144 and Hanja as 145, which SDL's
    /// scancodes are. Keyboards that send Right Alt and Right Ctrl for them
    /// read as those, with their modifier bits.
    #[test]
    fn korean_keys_read_as_smilebasic_4_reads_them() {
        assert_eq!(Scancode::Lang1 as i32, 144);
        assert_eq!(Scancode::Lang2 as i32, 145);
        assert_eq!(Scancode::RAlt as i32, 230);
        assert_eq!(Scancode::RCtrl as i32, 228);
        assert_eq!(modifiers(|k| k == Scancode::RAlt), 8);
        assert_eq!(modifiers(|k| k == Scancode::RCtrl), 4);
        assert_eq!(modifiers(|k| k == Scancode::LShift), 2);
        assert_eq!(modifiers(|k| k == Scancode::RGui), 1);
        assert_eq!(modifiers(|_| false), 0);
        // TEST69K: Caps Lock sets no bit.
        assert_eq!(modifiers(|k| k == Scancode::CapsLock), 0);
    }

    /// Returns the DIRECT mode line after `key` was pressed with `keymod`
    /// and typed `text`, and then `frames` frames with the keys that `held`
    /// gives for each held.
    fn prompt_after(
        keys: &mut Typing,
        (key, keymod, text): (Scancode, Mod, &str),
        frames: usize,
        held: impl Fn(usize) -> Vec<Scancode>,
    ) -> String {
        let mut m = machine(false);
        type_key(keys, &mut m.rt, key, keymod, text, true);
        for i in 0..frames {
            let mut state = State::default();
            for k in held(i) {
                state.set_key(k as i32 as u8, true);
            }
            m.rt.input.live = state;
            m.frame();
        }
        last_row(&m).unwrap_or_default()
    }

    /// A held key's repeats type what the modifiers held give then: 1 with
    /// Shift pressed in the meantime types "!" 19 frames later, and A "a".
    #[test]
    fn repeats_type_what_shift_gives_now() {
        let mut keys = typing();
        let with_shift = |key| {
            move |i| match i {
                0..5 => vec![key],
                _ => vec![key, Scancode::LShift],
            }
        };
        let one = (Scancode::_1, Mod::NOMOD, "1");
        assert_eq!(
            prompt_after(&mut keys, one, 30, with_shift(Scancode::_1)),
            "1!!"
        );
        let a = (Scancode::A, Mod::NOMOD, "a");
        assert_eq!(
            prompt_after(&mut keys, a, 30, with_shift(Scancode::A)),
            "Aaa"
        );
    }

    /// A key pressed with Ctrl types nothing, but if it is still held after
    /// Ctrl is released, it repeats.
    #[test]
    fn a_key_pressed_with_ctrl_repeats_once_ctrl_is_let_go() {
        let mut keys = typing();
        let a = (Scancode::A, Mod::LCTRLMOD, "a");
        assert_eq!(prompt_after(&mut keys, a, 23, |_| vec![Scancode::A]), "AA");
    }

    /// A keypad key, which the layout gives no character for, repeats what
    /// the computer typed for it.
    #[test]
    fn a_keypad_key_repeats_what_it_typed() {
        let mut keys = typing();
        let one = (Scancode::Kp1, Mod::NOMOD, "1");
        assert_eq!(
            prompt_after(&mut keys, one, 21, |_| vec![Scancode::Kp1]),
            "11"
        );
    }

    /// Alt with a key types SmileBASIC 4's own character, regardless of the
    /// text the computer gave, with either Alt and Shift or not, or nothing
    /// for keys without one.
    #[test]
    fn alt_types_smilebasic_4s_own_characters() {
        let mut keys = typing();
        let left = Mod::LALTMOD;
        assert_eq!(press(&mut keys, Scancode::A, left, "\u{E5}", true), "E2EC");
        assert_eq!(
            press(&mut keys, Scancode::A, Mod::RALTMOD, "a", true),
            "E2EC"
        );
        let shift_alt = left | Mod::LSHIFTMOD;
        assert_eq!(press(&mut keys, Scancode::A, shift_alt, "A", true), "E2EC");
        assert_eq!(press(&mut keys, Scancode::V, left, "v", true), "2606");
        assert_eq!(press(&mut keys, Scancode::_3, left, "3", true), "");
        // With Ctrl too, nothing.
        let ctrl_alt = left | Mod::LCTRLMOD;
        assert_eq!(press(&mut keys, Scancode::A, ctrl_alt, "a", true), "");
        // Right Alt as the key held, on a layout that makes it Han/Eng.
        let mut held = State::default();
        held.set_key(Scancode::RAlt as i32 as u8, true);
        keys.hold(&held);
        assert_eq!(press(&mut keys, Scancode::A, Mod::NOMOD, "a", true), "E2EC");
        // Still held, it repeats.
        keys.hold(&State::default());
        let alt_a = (Scancode::A, left, "a");
        let alt_held = |_| vec![Scancode::A, Scancode::LAlt];
        let repeated = prompt_after(&mut keys, alt_a, 21, alt_held);
        assert_eq!(repeated, "\u{E2EC}\u{E2EC}");
    }

    /// On a layout where Right Alt is AltGr, it types the layout's
    /// character with keys that have one, and SmileBASIC 4's character with
    /// the rest. Left Alt always types SmileBASIC 4's characters.
    #[test]
    fn right_alt_types_the_layouts_alt_gr_characters() {
        let mut keys = Typing::with_layout(alt_gr_layout);
        let alt_gr = Mod::MODEMOD;
        assert_eq!(press(&mut keys, Scancode::Q, alt_gr, "@", true), "40");
        assert_eq!(
            press(&mut keys, Scancode::E, alt_gr, "\u{20AC}", true),
            "20AC"
        );
        assert_eq!(press(&mut keys, Scancode::A, alt_gr, "a", true), "E2EC");
        let left = Mod::LALTMOD;
        assert_eq!(press(&mut keys, Scancode::Q, left, "q", true), "E2F0");
        // "@" repeats as the key is held.
        let q = (Scancode::Q, Mod::RALTMOD | alt_gr, "@");
        let held = |_| vec![Scancode::Q, Scancode::RAlt];
        assert_eq!(prompt_after(&mut keys, q, 21, held), "@@");
    }
}
