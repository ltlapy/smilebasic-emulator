//! The Simple UI's welcome screen, which takes the first button pressed as A.

use sb_runtime::Framebuffer;
use sb_runtime::font::Font;
use sdl3::gamepad::Button;
use sdl3::keyboard::Keycode;

use super::{BACKDROP, CAP_HEIGHT, Cap, cap_width, draw_cap};
use crate::ui::{
    CHAR, DISABLED, LINE, PAD, Rect, TEXT, draw_text, draw_text_double, fill, text_width,
};
use crate::web;
use crate::windows::program_dialog::wrap;
use crate::windows::projects::FOLDER;

/// The text of the welcome screen, below the emulator's name.
pub(super) const WELCOME_LINES: [&str; 3] = [
    "Runs SmileBASIC 4 games and programs.",
    "Select+A opens the menu.",
    "Select+Start quits.",
];

/// The lines to show: in a browser, without the one about quitting.
fn welcome_lines() -> &'static [&'static str] {
    match web::IN_BROWSER {
        true => &WELCOME_LINES[..2],
        false => &WELCOME_LINES,
    }
}

/// The text around the A in "Press A to continue".
const PRESS: (&str, &str) = ("Press", "to continue");

const WELCOME_NOTE: &str = "The button you press is used as A.";

/// What the welcome screen asks for next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Welcomed {
    Stay,
    /// Continue to the game list, with Swap A/B and X/Y set to this if a
    /// button said which is A.
    Continue(Option<bool>),
}

/// The screen that the Simple UI shows the first time it starts: what this
/// is, how to open the menu, and "Press A to continue". The button pressed
/// for it is A from then on, the right or the bottom one, regardless of the
/// label printed on it or the system's mapping of it.
pub struct Welcome {
    /// SDL's right or bottom face button, by its place, that was pressed
    /// while the screen showed. Its release continues to the game list, so
    /// that a button held when the screen appeared does nothing, and the
    /// setting does not change under a held button.
    pub(super) pressed: Option<Button>,
    pub(super) size: (u32, u32),
    /// The lines, wrapped to the UI's width.
    pub(super) lines: Vec<String>,
    pub(super) note: Vec<String>,
    /// The name is drawn twice its size where it fits.
    pub(super) big_title: bool,
}

impl Welcome {
    pub fn new(size: (u32, u32)) -> Welcome {
        let mut welcome = Welcome {
            pressed: None,
            size: (0, 0),
            lines: Vec::new(),
            note: Vec::new(),
            big_title: false,
        };
        welcome.set_size(size);
        welcome
    }

    pub fn set_size(&mut self, size: (u32, u32)) {
        if size == self.size {
            return;
        }
        self.size = size;
        let room = size.0.saturating_sub(2 * PAD).max(CHAR);
        let wrapped = |text: &str| wrap(text, room);
        self.lines = welcome_lines().iter().flat_map(|l| wrapped(l)).collect();
        self.note = wrapped(WELCOME_NOTE);
        self.big_title = 2 * text_width(crate::TITLE) <= room;
    }

    /// A button was pressed: `button` as [`crate::input::controls::face`] maps it
    /// with `swap`, the current setting.
    pub fn pad_down(&mut self, button: Button, swap: bool) {
        let placed = crate::input::controls::face(button, swap);
        if self.pressed.is_none() && matches!(placed, Button::East | Button::South) {
            self.pressed = Some(placed);
        }
    }

    /// A button was released: the one pressed for the screen says which is
    /// A.
    pub fn pad_up(&mut self, button: Button, swap: bool) -> Welcomed {
        let placed = crate::input::controls::face(button, swap);
        match self.pressed {
            Some(pressed) if pressed == placed => Welcomed::Continue(Some(placed == Button::South)),
            _ => Welcomed::Stay,
        }
    }

    /// Enter continues and leaves the setting unchanged.
    pub fn key(&self, key: Keycode) -> Welcomed {
        match key {
            Keycode::Return | Keycode::KpEnter => Welcomed::Continue(None),
            _ => Welcomed::Stay,
        }
    }

    /// The height of the text, from the name to the note.
    pub(super) fn text_height(&self) -> u32 {
        let title = if self.big_title { 2 * LINE } else { LINE };
        let lines = (self.lines.len() + 1 + self.note.len()) as u32 * LINE;
        title + PAD + lines + 2 * PAD
    }

    pub fn draw(&self, fb: &mut Framebuffer, font: &Font) {
        let (w, h) = self.size;
        fill(fb, Rect { x: 0, y: 0, w, h }, BACKDROP);
        let centered = |text_w: u32| w.saturating_sub(text_w) / 2;
        let mut y = h.saturating_sub(self.text_height()) / 2;
        let name = crate::TITLE;
        if self.big_title {
            let x = centered(2 * text_width(name));
            draw_text_double(fb, font, x, y + LINE - CHAR, name, TEXT);
            y += 2 * LINE;
        } else {
            draw_text(fb, font, centered(text_width(name)), y + 4, name, TEXT);
            y += LINE;
        }
        y += PAD;
        let text_y = |y: u32| y + (LINE - CHAR) / 2;
        for line in &self.lines {
            draw_text(
                fb,
                font,
                centered(text_width(line)),
                text_y(y),
                line,
                FOLDER,
            );
            y += LINE;
        }
        y += PAD;
        // "Press", the A drawn the same as in the hints, "to continue".
        let (before, after) = PRESS;
        let cap = Cap::Name("A");
        let gap = CHAR / 2;
        let whole = text_width(before) + gap + cap_width(cap) + gap + text_width(after);
        let mut x = centered(whole);
        draw_text(fb, font, x, text_y(y), before, TEXT);
        x += text_width(before) + gap;
        let r = Rect {
            x,
            y: y + (LINE - CAP_HEIGHT) / 2,
            w: cap_width(cap),
            h: CAP_HEIGHT,
        };
        draw_cap(fb, font, r, cap);
        x += r.w + gap;
        draw_text(fb, font, x, text_y(y), after, TEXT);
        y += LINE + PAD;
        for line in &self.note {
            draw_text(
                fb,
                font,
                centered(text_width(line)),
                text_y(y),
                line,
                DISABLED,
            );
            y += LINE;
        }
    }
}

// The bars at the top and the bottom of the Simple UI's screens, which
// the game list and the pause menu share.
